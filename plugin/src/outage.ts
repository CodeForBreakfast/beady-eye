import { Equal } from 'effect'
import type { Down } from './watcher'

/** A message telling the session the watcher cannot watch some beads. Ids
 * grow in the order the messages go to the session. */
export type MessageId = number

/** What the session has been told of an outage at a bead, from the first
 * message saying the watcher cannot watch it until the one saying it is
 * back. */
export interface Telling {
  /** The first message, so that word of a message from an earlier outage
   * changes nothing. */
  readonly first: MessageId
  /** The latest message, and whether it has reached the session. */
  readonly latest: {
    readonly id: MessageId
    readonly why: Down
    /** When the connection went down for `why`, so that a reason which
     * clears and returns is told of as a new one. */
    readonly reasonSince: number
    readonly fate: 'pending' | 'sent' | 'lost'
  }
  /** The reason in the latest message that reached the session. */
  readonly sent: Down | undefined
}

/** Whether the watcher is watching a bead, and what the session has been
 * told of an outage there. A bead that answers again keeps its telling
 * until the session is told the watcher is back, since it waits for the
 * other beads the session was told of. */
export type Connection =
  | { readonly is: 'connecting' }
  | { readonly is: 'answering'; readonly telling: Telling | undefined }
  | {
      readonly is: 'down'
      readonly why: Down
      /** When the outage began, in milliseconds. */
      readonly since: number
      /** When the connection went down for `why`, in milliseconds. */
      readonly reasonSince: number
      readonly telling: Telling | undefined
    }

export const connecting: Connection = { is: 'connecting' }

const tellingOf = (connection: Connection) =>
  connection.is === 'connecting' ? undefined : connection.telling

/** Whether the session is to be told the watcher is back once the bead
 * answers: it was sent a message saying the bead is down, or one is on its
 * way. */
export const owesBack = (connection: Connection) => {
  const telling = tellingOf(connection)
  return telling !== undefined && (telling.sent !== undefined || telling.latest.fate === 'pending')
}

/** `telling` once the connection has gone down for `why` at `now`: a message
 * on its way that gives `why` tells the session of this time too. */
const goneDownAgain = (telling: Telling | undefined, why: Down, now: number) =>
  telling?.latest.fate === 'pending' && Equal.equals(telling.latest.why, why)
    ? { ...telling, latest: { ...telling.latest, reasonSince: now } }
    : telling

/** The connection once it has failed for `why` at `now`. */
export const wentDown = (connection: Connection, why: Down, now: number): Connection => {
  if (connection.is === 'down') {
    if (Equal.equals(connection.why, why)) return connection
    const telling = goneDownAgain(connection.telling, why, now)
    return { ...connection, why, reasonSince: now, telling }
  }
  const telling = owesBack(connection) ? goneDownAgain(tellingOf(connection), why, now) : undefined
  return { is: 'down', why, since: now, reasonSince: now, telling }
}

/** The connection once the watcher answers on it. */
export const answered = (connection: Connection): Connection => ({
  is: 'answering',
  telling: tellingOf(connection),
})

/** The connection once the session has been told the watcher is back. */
export const toldBack = (connection: Connection): Connection =>
  connection.is === 'answering' ? { is: 'answering', telling: undefined } : connection

/** The reason the session will believe once the messages on their way have
 * reached it or been lost. */
const toBelieve = ({ latest, sent }: Telling) => (latest.fate === 'lost' ? sent : latest.why)

/** Whether a message would tell the session something new of why the bead
 * is down: it was told nothing of the outage, or will believe another reason
 * than this one. */
export const toTell = (connection: Connection) => {
  if (connection.is !== 'down') return false
  const { telling, why } = connection
  return telling === undefined || !Equal.equals(toBelieve(telling), why)
}

/** When the bead is to have the session told why it is down, given how long
 * the watcher has to come back: once the outage has lasted that long where
 * the session was told nothing of it, and once a new reason has held that
 * long where it was told another. A reason whose message could not be sent
 * goes with the next message while it holds, but sends none itself, so a
 * session that cannot be sent messages is not sent more. */
export const dueAt = (connection: Connection, quietFor: number) => {
  if (!toTell(connection) || connection.is !== 'down') return undefined
  const { telling, why, since, reasonSince } = connection
  if (telling === undefined) return since + quietFor
  const { latest } = telling
  return Equal.equals(latest.why, why) && latest.reasonSince === reasonSince
    ? undefined
    : reasonSince + quietFor
}

/** The connection once message `id` tells the session why it is down. */
export const offered = (connection: Connection, id: MessageId): Connection => {
  if (connection.is !== 'down') return connection
  const { why, reasonSince, telling } = connection
  return {
    ...connection,
    telling: {
      first: telling?.first ?? id,
      latest: { id, why, reasonSince, fate: 'pending' },
      sent: telling?.sent,
    },
  }
}

const settling = (
  connection: Connection,
  id: MessageId,
  settle: (telling: Telling) => Telling,
): Connection => {
  if (connection.is === 'connecting') return connection
  const { telling } = connection
  if (telling === undefined || id < telling.first) return connection
  return { ...connection, telling: settle(telling) }
}

/** The connection once message `id`, which gave `why`, has reached the
 * session. */
export const sent = (connection: Connection, id: MessageId, why: Down) =>
  settling(connection, id, ({ first, latest }) => ({
    first,
    latest: latest.id === id ? { ...latest, fate: 'sent' } : latest,
    sent: why,
  }))

/** The connection once message `id` could not be sent, which leaves the
 * session believing the last message it was sent. */
export const lost = (connection: Connection, id: MessageId) =>
  settling(connection, id, (telling) =>
    telling.latest.id === id
      ? { ...telling, latest: { ...telling.latest, fate: 'lost' } }
      : telling,
  )

/** Which of `connections` a message at `now` is to tell of: none until one of
 * them is due, and then every one with something new to tell, except a bead
 * the session was told of whose new reason has not yet held as long. So beads
 * the watcher let down together are told of in one message, and a reason that
 * comes and goes while another bead falls due is not. */
export const toTellAt = <K>(
  connections: ReadonlyMap<K, Connection>,
  now: number,
  quietFor: number,
): readonly K[] => {
  const isDue = (connection: Connection) => {
    const at = dueAt(connection, quietFor)
    return at !== undefined && at <= now
  }
  const isSettling = (connection: Connection) => {
    const at = dueAt(connection, quietFor)
    return (
      connection.is === 'down' && connection.telling !== undefined && at !== undefined && at > now
    )
  }
  if (![...connections.values()].some(isDue)) return []
  return [...connections]
    .filter(([, connection]) => toTell(connection) && !isSettling(connection))
    .map(([key]) => key)
}

/** Which of `connections` the session is now to be told are back: every one
 * it was told is down, once none of those is still down. */
export const backNow = <K>(connections: ReadonlyMap<K, Connection>): readonly K[] => {
  const owing = [...connections].filter(([, connection]) => owesBack(connection))
  return owing.some(([, connection]) => connection.is === 'down') ? [] : owing.map(([key]) => key)
}
