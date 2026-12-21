import { Equal } from 'effect'
import type { Down } from './watcher'

/** What the session has been told of an outage at a bead, from the first
 * message saying the watcher cannot watch it until the one saying it is
 * back. */
export interface Telling {
  /** The latest message, and whether it has reached the session. */
  readonly latest: {
    readonly why: Down
    /** The number of the failure that let the bead down for `why`, so that
     * a reason which clears and returns is told of as a new one, however
     * soon it returns. */
    readonly reasonFrom: number
    readonly fate: 'pending' | 'sent' | 'lost'
    /** Whether it told of an outage before the one the connection is in or
     * carries, which a time cannot say, since one outage can end and another
     * begin in the same moment. */
    readonly ofAnEarlierOutage: boolean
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
  | {
      readonly is: 'answering'
      readonly telling: Telling | undefined
      /** The number of the connection's latest failure the bead has heard,
       * where it has heard one. */
      readonly heard: number | undefined
      /** The outage a new connection ended before the watcher said anything
       * of the bead, which goes on where the connection fails before it
       * does. */
      readonly ending: Outage | undefined
    }
  | {
      readonly is: 'down'
      readonly why: Down
      /** When the outage began, in milliseconds. */
      readonly since: number
      /** When the connection went down for `why`, in milliseconds. */
      readonly reasonSince: number
      /** The number of the failure that let the bead down for `why`. */
      readonly reasonFrom: number
      /** The number of the connection's latest failure the bead has heard,
       * so that one yet to hear a newer failure waits until it has. */
      readonly heard: number
      readonly telling: Telling | undefined
    }

/** Why the watcher cannot watch a bead, and since when. */
interface Outage {
  readonly why: Down
  /** When the outage began, in milliseconds. */
  readonly since: number
  /** When the connection went down for `why`, in milliseconds. */
  readonly reasonSince: number
  /** The number of the failure that let the bead down for `why`. */
  readonly reasonFrom: number
}

export const connecting: Connection = { is: 'connecting' }

const outageOf = (connection: Connection): Outage | undefined => {
  if (connection.is === 'answering') return connection.ending
  if (connection.is !== 'down') return undefined
  const { why, since, reasonSince, reasonFrom } = connection
  return { why, since, reasonSince, reasonFrom }
}

const tellingOf = (connection: Connection) =>
  connection.is === 'connecting' ? undefined : connection.telling

const failureHeardOf = (connection: Connection) =>
  connection.is === 'connecting' ? undefined : connection.heard

/** Whether the session is to be told the watcher is back once the bead
 * answers: it was sent a message saying the bead is down, or one is on its
 * way. */
export const owesBack = (connection: Connection) => {
  const telling = tellingOf(connection)
  return telling !== undefined && (telling.sent !== undefined || telling.latest.fate === 'pending')
}

/** The connection once it has failed for `why` at `now`, the connection's
 * `failure`th failure. An outage that goes
 * on keeps all it told the session, a lost message included. A new one keeps
 * only what the session is owed the news that the watcher is back for, as
 * told of an earlier outage. */
export const wentDown = (
  connection: Connection,
  why: Down,
  now: number,
  failure: number,
): Connection => {
  if (connection.is === 'down') {
    const heard = { ...connection, heard: failure }
    return Equal.equals(connection.why, why)
      ? heard
      : { ...heard, why, reasonSince: now, reasonFrom: failure }
  }
  const ending = outageOf(connection)
  if (ending !== undefined) {
    const telling = tellingOf(connection)
    return wentDown({ is: 'down', ...ending, heard: failure, telling }, why, now, failure)
  }
  const owed = owesBack(connection) ? tellingOf(connection) : undefined
  const telling = owed && { ...owed, latest: { ...owed.latest, ofAnEarlierOutage: true } }
  return {
    is: 'down',
    why,
    since: now,
    reasonSince: now,
    reasonFrom: failure,
    heard: failure,
    telling,
  }
}

/** The connection once the watcher answers on it, `aboutTheBead` or only
 * about its project. The watcher can say nothing of a bead for as long as
 * it does not read the bead's project again, so an answer about the project
 * alone ends an outage, but one that resumes if the connection fails before
 * the watcher says anything of the bead. */
export const answered = (connection: Connection, aboutTheBead: boolean): Connection => ({
  is: 'answering',
  telling: tellingOf(connection),
  heard: failureHeardOf(connection),
  ending: aboutTheBead ? undefined : outageOf(connection),
})

/** The connection once the session has been told the watcher is back. */
export const toldBack = (connection: Connection): Connection =>
  connection.is === 'answering'
    ? { is: 'answering', telling: undefined, heard: connection.heard, ending: undefined }
    : connection

/** Whether a message would tell the session something new of why the bead
 * is down: it was told nothing of the outage, or the last message to reach
 * it gave another reason. A bead with a message on its way waits for that
 * message to reach the session or be lost, so the session is not told a
 * reason it already knows. */
export const toTell = (connection: Connection) => {
  if (connection.is !== 'down') return false
  const { telling, why } = connection
  if (telling === undefined) return true
  return telling.latest.fate !== 'pending' && !Equal.equals(telling.sent, why)
}

/** When the bead is to have the session told why it is down, given how long
 * the watcher has to come back: once the outage has lasted that long where
 * the session was told nothing of it, and once a new reason has held that
 * long where it was told another. A reason whose message could not be sent
 * goes with the next message while it holds, but sends none itself, so a
 * session that cannot be sent messages is not sent more. */
export const dueAt = (connection: Connection, quietFor: number) => {
  if (!toTell(connection) || connection.is !== 'down') return undefined
  const { telling, why, since, reasonSince, reasonFrom } = connection
  if (telling === undefined) return since + quietFor
  const { latest } = telling
  return Equal.equals(latest.why, why) && latest.reasonFrom === reasonFrom
    ? undefined
    : reasonSince + quietFor
}

/** The connection once a message tells the session why it is down. */
export const offered = (connection: Connection): Connection => {
  if (connection.is !== 'down') return connection
  const { why, reasonFrom, telling } = connection
  return {
    ...connection,
    telling: {
      latest: { why, reasonFrom, fate: 'pending', ofAnEarlierOutage: false },
      sent: telling?.sent,
    },
  }
}

/** The connection once the message on its way telling of it has reached the
 * session or been lost. A new outage's telling starts only once no message
 * is on its way, so the message is always the latest. A lost message from an
 * earlier outage, where none reached the session, leaves it told nothing of
 * this one. */
const settled = (connection: Connection, fate: 'sent' | 'lost'): Connection => {
  if (connection.is === 'connecting' || connection.telling === undefined) return connection
  const { telling } = connection
  const fromAnEarlierOutage = outageOf(connection) !== undefined && telling.latest.ofAnEarlierOutage
  if (fate === 'lost' && telling.sent === undefined && fromAnEarlierOutage) {
    return { ...connection, telling: undefined }
  }
  const latest = { ...telling.latest, fate }
  const sent = fate === 'sent' ? latest.why : telling.sent
  return { ...connection, telling: { latest, sent } }
}

/** The connection once the message on its way has reached the session. */
export const sent = (connection: Connection) => settled(connection, 'sent')

/** The connection once the message on its way could not be sent, which
 * leaves the session believing the last message it was sent. */
export const lost = (connection: Connection) => settled(connection, 'lost')

/** Which of `connections` a message at `now` is to tell of: none until one of
 * them is due, and then every one with something new to tell, except a bead
 * the session was told of whose new reason has not yet held as long. So beads
 * the watcher let down together are told of in one message, and a reason that
 * comes and goes while another bead falls due is not. A bead yet to hear
 * the connection's `lastFailure` waits until it has, so a message tells each
 * bead it lists the one reason it records, and has held as long. */
export const toTellAt = <K>(
  connections: ReadonlyMap<K, Connection>,
  now: number,
  quietFor: number,
  lastFailure: number | undefined,
): readonly K[] => {
  const hasHeardTheLatest = (connection: Connection) =>
    connection.is === 'down' && connection.heard === lastFailure
  const isDue = (connection: Connection) => {
    const at = dueAt(connection, quietFor)
    return at !== undefined && at <= now && hasHeardTheLatest(connection)
  }
  const isSettling = (connection: Connection) => {
    const at = dueAt(connection, quietFor)
    return (
      connection.is === 'down' && connection.telling !== undefined && at !== undefined && at > now
    )
  }
  if (![...connections.values()].some(isDue)) return []
  return [...connections]
    .filter(
      ([, connection]) =>
        toTell(connection) && !isSettling(connection) && hasHeardTheLatest(connection),
    )
    .map(([key]) => key)
}

/** Which of `connections` the session is now to be told are back: every one
 * it was told is down, once none of those is still down, has a message on
 * its way or has yet to hear the connection's `lastFailure`. So the session
 * is never told the watcher is back by a message that overtakes one it
 * could not be sent, nor once the connection has gone down again. */
export const backNow = <K>(
  connections: ReadonlyMap<K, Connection>,
  lastFailure: number | undefined,
): readonly K[] => {
  const owing = [...connections].filter(([, connection]) => owesBack(connection))
  const waiting = owing.some(
    ([, connection]) =>
      connection.is === 'down' ||
      tellingOf(connection)?.latest.fate === 'pending' ||
      failureHeardOf(connection) !== lastFailure,
  )
  return waiting ? [] : owing.map(([key]) => key)
}

/** Why the watcher is down, as the bead to hear the latest of the
 * connection's failures gives it. Every watch hears the one connection to the
 * watcher, so the latest reason is the one that holds now. */
export const latestReason = (connections: readonly Connection[]) => {
  const down = connections.filter((connection) => connection.is === 'down')
  return down.reduce<(typeof down)[number] | undefined>(
    (latest, connection) =>
      latest === undefined || connection.heard > latest.heard ? connection : latest,
    undefined,
  )?.why
}
