// The beads a session watches, kept on disk under its session id so a server
// started again for the same session watches them again. `docs/design.md`'s
// *Watching a bead* is the design.

import { homedir } from 'node:os'
import { join } from 'node:path'
import {
  Array as Arr,
  Clock,
  Config,
  Data,
  Deferred,
  Duration,
  Effect,
  Equal,
  Fiber,
  FiberSet,
  FileSystem,
  Match,
  Option,
  Predicate,
  Queue,
  Result,
  Schema,
  type Scope,
  Semaphore,
  Stream,
  SubscriptionRef,
} from 'effect'
import {
  answered,
  backNow,
  type Connection,
  connecting,
  lost,
  offered,
  owesBack,
  sent,
  toldBack,
  toTellAt,
  wentDown,
} from './outage'
import {
  AgentSessionKey,
  type AnswerLine,
  askAbout,
  type Batch,
  Bead,
  type BeadId,
  CommentCount,
  type Down,
  type Freshness,
  type Heard,
  type LetDown,
  type ProjectAnswer,
  type ProjectName,
  type Row,
  type Said,
  type SessionId,
  SocketDown,
  StatusWord,
  shareTheWatcher,
  steadyNow,
  type Unreachable,
  WatchedProjects,
  type WatcherLocation,
  WatcherTiming,
} from './watcher'

/** What a tool says back, and whether it refused what it was asked. */
export interface Answer {
  readonly text: string
  readonly refused: boolean
}

/** The kind of channel block a message arrives in, each carrying the
 * attributes the server's instructions publish for it. */
export type Block =
  | {
      readonly is: 'bead'
      readonly project: ProjectName
      readonly id: BeadId
      readonly status: StatusWord
      readonly ready: boolean
    }
  | { readonly is: 'gone'; readonly project: ProjectName; readonly id: BeadId }
  | { readonly is: 'watcher'; readonly watcher: 'down' | 'answering' }
  | {
      readonly is: 'tracker'
      readonly project: ProjectName
      readonly tracker: 'unreachable' | 'ok'
    }
  | { readonly is: 'watches'; readonly watches: 'unreadable' | 'unkept' }
  | { readonly is: 'refusal'; readonly project: ProjectName; readonly id: BeadId }

/** A message for the session, and the channel block it arrives in. */
export interface News {
  readonly content: string
  readonly block: Block
  /** Keep what the message told, once the session has been sent it. */
  readonly told: Effect.Effect<void>
  /** Release what the message held while it was on its way, once the session
   * could not be sent it. */
  readonly unsent?: Effect.Effect<void>
}

const Told = Schema.Union([
  Schema.Struct({
    is: Schema.Literal('bead'),
    title: Schema.String,
    status: StatusWord,
    ready: Schema.Boolean,
    comments: Schema.optionalKey(CommentCount),
    closeReason: Schema.optionalKey(Schema.String),
  }),
  Schema.Struct({ is: Schema.Literal('gone') }),
])

/** What the session was last told of a bead, which is what the watcher last
 * said of it but for a refusal. */
type Told = typeof Told.Type

/** What the watcher last said of a watched bead. A refusal keeps what was
 * heard of the bead before it, which the next batch is compared with. */
type Standing =
  | { readonly is: 'unheard' }
  | Told
  | { readonly is: 'refused'; readonly reason: string; readonly heard: Option.Option<Told> }

/** What is known of a watched bead from its connection. */
interface Known {
  standing: Standing
  /** What the session was last told of the bead, which is what is kept on
   * disk, so a change a server never told is told by the next. */
  told: Told | undefined
  connection: Connection
  /** The comments heard while news of the bead is held back, for the
   * message that carries that news. */
  held: Held | undefined
}

/** The comments heard on a bead while news of it was held back, as the
 * session would have been told them: the bead as it was heard when holding
 * began, each comment whose text was heard, how many more its count says
 * arrived, and how many of the oldest texts were dropped to keep
 * `heldCommentsKept`. */
interface Held {
  readonly from: Told
  readonly comments: Comment[]
  uncarried: number
  dropped: number
}

/** Why the watcher cannot watch the bead, where it cannot. */
const downBecause = (connection: Connection) =>
  connection.is === 'down' ? connection.why : undefined

/** Why the watcher is down, as the latest of `connections` to be let down
 * gives it. Every watch hears the one connection to the watcher, so the
 * latest reason is the one that holds now. */
const latestDown = (connections: readonly Connection[]) => {
  const down = connections.filter((connection) => connection.is === 'down')
  return down.reduce<(typeof down)[number] | undefined>(
    (latest, connection) =>
      latest === undefined || connection.reasonSince > latest.reasonSince ? connection : latest,
    undefined,
  )?.why
}

/** Whether the session has been told it watches a bead. Only a watch it has
 * not been told of can still be refused. An accepting watch's `answer` is done
 * once the session's file keeps it, with why not where it does not. */
type Acceptance =
  | { readonly is: 'unaccepted' }
  | { readonly is: 'accepting'; readonly answer: Deferred.Deferred<void, Refusal> }
  | { readonly is: 'accepted' }

interface Watch {
  readonly bead: Bead
  readonly known: Known
  acceptance: Acceptance
  /** Whether the session asked for the watch, rather than holding the work
   * the bead is part of. */
  asked: boolean
  /** Done once the watcher has answered, been found down, or the watch has
   * stopped. */
  readonly firstHeard: Deferred.Deferred<void>
  readonly connection: Fiber.Fiber<void>
}

const isAccepted = ({ acceptance }: Watch) => acceptance.is === 'accepted'

/** Whether `batch`, handed to a bead's watch, is the watcher answering for
 * that bead: it refuses the watch, says something of the bead, or says its
 * tracker cannot be read. An answer for its project that says none of these
 * leaves a bead the watcher is not watching still down. */
const answersForTheBead = (batch: Batch) =>
  batch.is === 'refused' || batch.lines.length > 0 || batch.freshness.tracker !== 'ok'

const watchesDirectory = Config.NonEmptyString('XDG_STATE_HOME').pipe(
  Config.withDefault(join(homedir(), '.local', 'state')),
  Config.map((state) => join(state, 'beady-eye', 'watches')),
)

const KeptWatches = Schema.fromJsonString(
  Schema.Array(
    Schema.Struct({
      ...Bead.fields,
      told: Schema.optional(Told),
      held: Schema.optionalKey(Schema.Literal(true)),
    }),
  ),
)

/** The bead a bead or gone line names. */
const beadNamedIn = (said: Said): Bead | undefined => {
  if (said.line === 'bead') return { project: said.project, id: said.row.id }
  if (said.line === 'gone') return { project: said.project, id: said.id }
  return undefined
}

const isAbout = (said: Said, bead: Bead) => {
  const named = beadNamedIn(said)
  return named?.project === bead.project && named.id === bead.id
}

/** What the plugin last heard of the bead, kept through a refusal. */
const heardOf = (standing: Standing): Told | undefined =>
  Match.value(standing).pipe(
    Match.discriminatorsExhaustive('is')({
      bead: (told) => told,
      gone: (told) => told,
      refused: ({ heard }) => Option.getOrUndefined(heard),
      unheard: () => undefined,
    }),
  )

/** What the watcher has said of the bead once `batch` is heard, where `was`
 * is what it had said before. */
const standingIn = (batch: Batch, bead: Bead, was: Standing): Standing => {
  if (batch.is === 'refused') {
    return {
      is: 'refused',
      reason: batch.refused.reason,
      heard: Option.fromUndefinedOr(heardOf(was)),
    }
  }
  const said = Arr.findLast(batch.lines, (line) => isAbout(line, bead))
  if (Option.isNone(said)) return was
  if (said.value.line === 'gone') return { is: 'gone' }
  if (said.value.line !== 'bead') return was
  const { row, ready } = said.value
  const { title, status, comment_count, close_reason } = row
  return {
    is: 'bead',
    title,
    status,
    ready,
    ...(comment_count === undefined ? {} : { comments: comment_count }),
    ...(close_reason === undefined ? {} : { closeReason: close_reason }),
  }
}

/** Each comment on `bead` whose event line is among `lines`. */
const commentsIn = (lines: readonly AnswerLine[], bead: Bead) =>
  Arr.filterMap(lines, (said) =>
    said.line === 'event' &&
    said.project === bead.project &&
    said.event.issue_id === bead.id &&
    said.event.comment !== undefined
      ? Result.succeed(said.event.comment)
      : Result.failVoid,
  )

/** Text a tracker's writer chose, on one line in quotes, so it cannot pass
 * for a line of the message. */
const quoted = (text: string) => JSON.stringify(text)

const plural = (count: number, one: string, many: string) => (count === 1 ? one : many)

type Comment = ReturnType<typeof commentsIn>[number]

const commentLine = ({ author, text }: Comment) => `${quoted(author)} commented: ${quoted(text)}`

/** How many comments the bead's count says arrived from `before` to `now`,
 * where both give a count. */
const countedFrom = (before: Told, now: Told) =>
  before.is === 'gone' ||
  now.is === 'gone' ||
  before.comments === undefined ||
  now.comments === undefined
    ? undefined
    : now.comments - before.comments

/** How many comments the bead's count says arrived from `before` to `now`
 * beyond the `carried` whose text the session is told, or none where either
 * gives no count. */
const uncarriedBy = (before: Told, now: Told, carried: number) =>
  Math.max(0, (countedFrom(before, now) ?? carried) - carried)

/** How many of the `carried` comments whose text a batch from `before` to
 * `now` carries the bead's count gave before the batch, or none where either
 * gives no count. */
const carriedLateBy = (before: Told, now: Told, carried: number) =>
  Math.max(0, carried - (countedFrom(before, now) ?? carried))

/** The line telling the session that `uncarried` comments arrived whose text
 * it is not told, `more` than those whose text it is, where any did. */
const uncarriedLine = (uncarried: number, more: boolean) =>
  uncarried === 0
    ? []
    : [
        `${uncarried} ${more ? 'more ' : ''}${plural(uncarried, 'comment', 'comments')} arrived. Read ${plural(uncarried, 'it', 'them')} with bd.`,
      ]

/** What the session is told of the bead itself going from `before` to `now`:
 * its status, its readiness, and its going from its tracker or coming back. */
const standingChangesFrom = (before: Told, now: Told): string[] => {
  if (before.is === 'gone' || now.is === 'gone') {
    if (before.is === now.is) return []
    return now.is === 'gone'
      ? ['It has gone from its tracker.']
      : [`It is back in its tracker, ${now.status}.`]
  }
  const changes: string[] = []
  if (now.status !== before.status) {
    const reason =
      now.status === 'closed' && now.closeReason !== undefined
        ? `, with the reason ${quoted(now.closeReason)}`
        : ''
    changes.push(`Its status went from ${before.status} to ${now.status}${reason}.`)
  }
  if (now.ready !== before.ready) {
    changes.push(now.ready ? 'It became ready.' : 'It is no longer ready.')
  }
  return changes
}

/** What the session is told of the change from `before` to `now`, line by
 * line: a status, readiness, the bead going or coming back, and comments. */
const changesFrom = (
  before: Told,
  now: Told,
  lines: readonly AnswerLine[],
  bead: Bead,
): string[] => {
  const comments = commentsIn(lines, bead)
  return [
    ...standingChangesFrom(before, now),
    ...comments.map(commentLine),
    ...uncarriedLine(uncarriedBy(before, now, comments.length), comments.length > 0),
  ]
}

/** The message for the session where `bead` went from `before` to `now`
 * with something a waiting session acts on. */
const newsOf = (bead: Bead, before: Told, now: Told, lines: readonly AnswerLine[]) =>
  newsTelling(bead, before, now, changesFrom(before, now, lines, bead))

/** The message for the session telling `changes` to `bead`, which went from
 * `before` to `now`, where there are any. */
const newsTelling = (
  bead: Bead,
  before: Told,
  now: Told,
  changes: readonly string[],
): Omit<News, 'told'> | undefined => {
  if (changes.length === 0) return undefined
  const title = now.is === 'bead' ? now.title : before.is === 'bead' ? before.title : ''
  return {
    content: [
      `${named(bead)}, ${quoted(title)}, has changed.`,
      ...changes.map((change) => `- ${change}`),
    ].join('\n'),
    block:
      now.is === 'bead'
        ? { is: 'bead', project: bead.project, id: bead.id, status: now.status, ready: now.ready }
        : { is: 'gone', project: bead.project, id: bead.id },
  }
}

const named = ({ project, id }: Bead) => `${id} in ${project}`

/** The most comments on a bead whose text is kept while news of it is held
 * back from the session. A message telling the rest says how many earlier
 * ones were dropped. */
export const heldCommentsKept = 50

/** Keep in `known` the comments the session would have been told live of a
 * batch that took `bead` from `before` to `after`. */
const hold = (
  known: Known,
  bead: Bead,
  before: Told | undefined,
  after: Told | undefined,
  lines: readonly AnswerLine[],
) => {
  const from = before ?? after
  if (from === undefined) return
  const held = known.held ?? { from, comments: [], uncarried: 0, dropped: 0 }
  known.held = held
  const comments = commentsIn(lines, bead)
  held.comments.push(...comments)
  if (before !== undefined && after !== undefined) {
    const counted = held.uncarried + uncarriedBy(before, after, comments.length)
    held.uncarried = Math.max(0, counted - carriedLateBy(before, after, comments.length))
  }
  const over = held.comments.length - heldCommentsKept
  if (over > 0) {
    held.comments.splice(0, over)
    held.dropped += over
  }
}

/** What the session is told of the comments held on `bead` since `told`, the
 * bead as the session was last told of it. */
const heldCommentLines = (bead: Bead, told: Told, held: Held) => {
  const { from, comments, uncarried, dropped } = held
  const droppedLine =
    dropped === 0
      ? []
      : [
          `${dropped} earlier ${plural(dropped, 'comment', 'comments')} on ${named(bead)} ${plural(dropped, 'was', 'were')} not kept. Read ${plural(dropped, 'it', 'them')} with bd.`,
        ]
  return [
    ...droppedLine,
    ...comments.map(commentLine),
    ...uncarriedLine(uncarriedBy(told, from, 0) + uncarried, comments.length + dropped > 0),
  ]
}

const whyDown = (why: Down) => {
  if (why === 'nowhere') {
    return 'the bdi config names no watcher socket, and there is no runtime directory to look for one in'
  }
  if (why instanceof SocketDown) return howTheSocketLetItDown[why.why]
  return `the bdi config at ${why.config} cannot be read: ${why.reason}`
}

const howTheSocketLetItDown: Record<SocketDown['why'], string> = {
  refused: 'nothing there took the connection',
  untrusted:
    "the file there is not believed, because it is a link, is not a socket, is not the user's own, or is under a directory somebody else may write to",
  closed: 'it closed the connection',
  wedged: 'it stopped sending lines',
  protocol:
    'it speaks a protocol this plugin does not know, so the plugin and the watcher need releases that speak the same one',
}

/** The watcher, named by the socket the plugin dialled where that socket let
 * it down. */
const theWatcherNamed = (why: Down) =>
  why instanceof SocketDown ? `The watcher at ${why.at}` : 'The watcher'

/** Why the watcher is down, in a sentence. */
const isDown = (why: Down) => `${theWatcherNamed(why)} is down: ${whyDown(why)}.`

/** The ways a socket lets a connection down that a watcher restarting
 * gives. */
const mendingWays: readonly SocketDown['why'][] = ['refused', 'closed', 'wedged']

/** Whether connecting again can mend why the watcher is down, as it does
 * once a watcher that is restarting is back. */
const mendsItself = (why: Down) => why instanceof SocketDown && mendingWays.includes(why.why)

/** Why the watcher will not watch `bead`, given the reason it sent. */
const whyRefused = (bead: Bead, reason: string) =>
  reason === 'unknown-project'
    ? `The watcher does not read a project ${bead.project}.`
    : `The watcher refused to watch ${named(bead)}: ${reason}.`

const listed = (beads: readonly Bead[]) => beads.map((bead) => `- ${named(bead)}`)

/** What the session is to do about the watcher being down for `why`. */
const whatToDo = (why: Down) =>
  mendsItself(why)
    ? 'Nothing needs doing, since the plugin keeps trying to connect.'
    : 'Connecting again will not mend this, so tell the user.'

const watcherDown = (why: Down, beads: readonly Bead[]): Omit<News, 'told'> => ({
  content: [
    isDown(why),
    'These beads are not watched until it is back:',
    ...listed(beads),
    'Their watches are kept, and this session will be told when the watcher is back.',
    whatToDo(why),
    'Until it is back, a change to these beads reaches this session only when it reads them with bd.',
  ].join('\n'),
  block: { is: 'watcher', watcher: 'down' },
})

const watcherBack = (changed: readonly Omit<News, 'told'>[]): Omit<News, 'told'> => ({
  content: [
    'The watcher is answering again.',
    ...changed.map(({ content }) => content),
    'A comment made while it was down arrives as a count, without its text.',
  ].join('\n'),
  block: { is: 'watcher', watcher: 'answering' },
})

/** Which bd command failed and what bd said, quoted, where bdi could not
 * place the failure. */
const whatBdSaid = ({ command, said, error }: Unreachable): readonly string[] => {
  if (command === undefined) return []
  const ran = `bd was run as ${quoted(`bd ${command}`)}`
  if (said !== undefined) return [`${ran}, and said ${quoted(said)}.`]
  if (error !== undefined) return [`${ran}, and the system would not start it: ${quoted(error)}.`]
  return [`${ran}.`]
}

const trackerUnreachable = (
  project: ProjectName,
  why: Unreachable,
  beads: readonly Bead[],
): Omit<News, 'told'> => ({
  content: [
    `The watcher cannot reach the tracker of ${project}: ${why.reason}.`,
    ...whatBdSaid(why),
    'These beads keep their last known status until it can:',
    ...listed(beads),
    'This session will be told when it can.',
    'Nothing needs doing, since the watcher keeps trying. Until then bd may not reach the tracker either.',
  ].join('\n'),
  block: { is: 'tracker', project, tracker: 'unreachable' },
})

const watchRefused = (bead: Bead, reason: string): Omit<News, 'told'> => ({
  content: [
    `The watcher has stopped watching ${named(bead)}.`,
    whyRefused(bead, reason),
    'No change to the bead will reach this session until the watcher accepts the watch again. Unwatch it, or watch it again once the watcher can.',
  ].join('\n'),
  block: { is: 'refusal', project: bead.project, id: bead.id },
})

const trackerBack = (project: ProjectName): Omit<News, 'told'> => ({
  content: `The watcher reaches the tracker of ${project} again.`,
  block: { is: 'tracker', project, tracker: 'ok' },
})

const keptUnreadable = (
  why: string,
  aside: string | { readonly unmoved: string },
): Omit<News, 'told'> => ({
  content: [
    `The watches this session kept could not be read: ${why}.`,
    typeof aside === 'string'
      ? `The file was moved to ${aside}, and this session watches none of the beads it named. Watch again each bead the session still waits on.`
      : `It could not be moved aside: ${aside.unmoved}. This session watches none of the beads it named, and its next watch or unwatch writes over the file.`,
  ].join('\n'),
  block: { is: 'watches', watches: 'unreadable' },
})

const watchesUnkept = (why: string, beads: readonly Bead[]): Omit<News, 'told'> => ({
  content: [
    `The watches this session made before it had its current id could not be kept: ${why}.`,
    'These beads are watched until the plugin stops, and the next watch or unwatch that is kept keeps them:',
    ...listed(beads),
  ].join('\n'),
  block: { is: 'watches', watches: 'unkept' },
})

/** Why a tool call does not do what it was asked, which its answer says. */
class Refusal extends Data.TaggedError('Refusal')<{ readonly text: string }> {}

const told = (text: string): Answer => ({ text, refused: false })
const refuse = (text: string) => Effect.fail(new Refusal({ text }))

/** Answer a tool call with why it was refused, where it was. */
const answering = <R>(call: Effect.Effect<Answer, Refusal, R>) =>
  Effect.catchTag(call, 'Refusal', ({ text }) => Effect.succeed<Answer>({ text, refused: true }))

/** Fails with why the watcher will not watch `bead`, where it will not. */
const watchable = ({ bead, known: { standing } }: Watch): Effect.Effect<void, Refusal> =>
  Match.value(standing).pipe(
    Match.discriminatorsExhaustive('is')({
      bead: () => Effect.void,
      gone: () => refuse(`${bead.project} holds no bead ${bead.id}.`),
      refused: ({ reason }) => refuse(whyRefused(bead, reason)),
      unheard: () => Effect.void,
    }),
  )

const describe = ({ known: { standing } }: Watch): string =>
  Match.value(standing).pipe(
    Match.discriminatorsExhaustive('is')({
      bead: ({ title, status, ready }) => `"${title}", ${status}, ${ready ? 'ready' : 'not ready'}`,
      gone: () => 'gone from its tracker',
      refused: ({ reason }) => `refused by the watcher: ${reason}`,
      unheard: () => 'not heard of yet',
    }),
  )

const namesSession = ({ metadata }: Row, key: string, session: SessionId) =>
  Predicate.isObject(metadata) && Predicate.hasProperty(metadata, key) && metadata[key] === session

/** The beads the work `session` holds asks it to watch: each bead that is
 * not closed and names the session under `key`, and each gate that is one of
 * those beads or that one of them blocks, with the beads that gate blocks.
 * `bdi gates` puts a pull request's news on those last beads. */
const workHeld = (
  rows: ReadonlyMap<ProjectName, ReadonlyMap<BeadId, Row>>,
  key: string,
  session: SessionId,
): Bead[] =>
  [...rows].flatMap(([project, beads]) => {
    const blockedBy = (id: BeadId) =>
      [...beads.values()].filter(({ dependencies }) =>
        dependencies?.some(({ type, depends_on_id }) => type === 'blocks' && depends_on_id === id),
      )
    return [...beads.values()]
      .filter((row) => row.status !== 'closed' && namesSession(row, key, session))
      .flatMap((held) => {
        const gates = [held, ...blockedBy(held.id)].filter(
          ({ issue_type }) => issue_type === 'gate',
        )
        return [held, ...gates.flatMap((gate) => [gate, ...blockedBy(gate.id)])]
      })
      .map(({ id }) => ({ project, id }))
  })

export interface Watches {
  /** Take the session's id where it is a new one, watch again what the
   * session watched under it, and move every watch to it. `/clear` and
   * `/resume` give a running server's session another id. */
  learn(session: SessionId | undefined): Effect.Effect<void>
  watch(id: BeadId, project: ProjectName | undefined): Effect.Effect<Answer>
  unwatch(id: BeadId, project: ProjectName | undefined): Effect.Effect<Answer>
  readonly watching: Effect.Effect<Answer>
  /** Each message for the session, until the watches are let go. */
  readonly news: Stream.Stream<News>
}

/** A session's watches, each held until `unwatch`, or until the session lets
 * go of the work it held, or until the scope closes, which keeps what is on
 * disk. A bead named without a project is looked for in each of the watched
 * projects. */
export const makeWatches: Effect.Effect<
  Watches,
  never,
  WatcherLocation | WatchedProjects | AgentSessionKey | FileSystem.FileSystem | Scope.Scope
> = Effect.gen(function* () {
  const timing = yield* WatcherTiming
  const projects = yield* WatchedProjects
  const sessionKey = yield* AgentSessionKey
  const scope = yield* Effect.scope
  const fs = yield* FileSystem.FileSystem
  const directory = yield* Effect.orDie(watchesDirectory)
  const session = yield* SubscriptionRef.make<SessionId | undefined>(undefined)
  /** The session's file, once its watches are back. */
  let file: string | undefined
  const learning = yield* Semaphore.make(1)
  const keeping = yield* Semaphore.make(1)
  const watches = new Map<string, Watch>()
  const news = yield* Effect.acquireRelease(Queue.unbounded<News>(), Queue.shutdown)
  const withTheWatcher = yield* FiberSet.makeRuntime<WatcherLocation | FileSystem.FileSystem>()
  const theWatcher = yield* shareTheWatcher(session)

  const keyOf = ({ project, id }: Bead) => `${project} ${id}`

  const keepTold = (known: Known, told: Told | undefined) =>
    Effect.suspend(() => {
      known.told = told
      return Effect.ignoreCause(persist)
    })

  /** Take what a batch says of `bead`, and the message for the session
   * where it watches the bead and something it acts on has changed since it
   * was last told. A journal that answers again late sends a comment's
   * event line in a batch after its bead line. */
  const takeIn = (batch: Batch, bead: Bead, known: Known): Effect.Effect<News | undefined> =>
    Effect.gen(function* () {
      const before = heardOf(known.standing)
      const was = known.standing
      known.standing = standingIn(batch, bead, was)
      const after = heardOf(known.standing)
      const keep = keepTold(known, after)
      const watch = watches.get(keyOf(bead))
      if (watch === undefined || !isAccepted(watch)) {
        known.told = after
        return
      }
      if (batch.is === 'refused') {
        const again = was.is === 'refused' && was.reason === batch.refused.reason
        return again
          ? undefined
          : { ...watchRefused(bead, batch.refused.reason), told: Effect.void }
      }
      if (owesBack(known.connection)) {
        hold(known, bead, before, after, batch.lines)
        return
      }
      const said =
        before === undefined || after === undefined
          ? undefined
          : newsOf(bead, before, after, batch.lines)
      if (said !== undefined) return { ...said, told: keep }
      if (Equal.equals(known.told, before) && !Equal.equals(before, after)) yield* keep
      return undefined
    })

  const tell = (said: Omit<News, 'told'>, unsent: Effect.Effect<void> = Effect.void) =>
    Queue.offer(news, { ...said, told: Effect.void, unsent })

  /** Run `check` once the watcher or a tracker has had a minute to come
   * back. */
  const inAMinute = (check: Effect.Effect<void>) =>
    check.pipe(Effect.delay(timing.quietFor), Effect.forkIn(scope))

  /** Tell the session in one message of every watched bead the watcher
   * cannot watch that it is to hear of, once one of them is due at `at`. */
  const tellDownAt = (at: number): Effect.Effect<void> =>
    Effect.gen(function* () {
      const now = Math.max(yield* steadyNow, at)
      const accepted = [...watches.values()].filter(isAccepted)
      const connections = new Map(accepted.map((watch) => [watch, watch.known.connection]))
      const told = toTellAt(connections, now, Duration.toMillis(timing.quietFor))
      if (told.length === 0) return
      const why = latestDown(told.map(({ known }) => known.connection))
      if (why === undefined) return
      const downs = told.flatMap(({ bead, known }) => {
        const { connection } = known
        if (connection.is !== 'down') return []
        known.connection = offered(connection)
        return [{ bead, known }]
      })
      yield* Queue.offer(news, {
        ...watcherDown(
          why,
          downs.map(({ bead }) => bead),
        ),
        told: Effect.sync(() => {
          for (const { known } of downs) known.connection = sent(known.connection)
        }).pipe(Effect.andThen(tellWhatWasHeld)),
        unsent: Effect.sync(() => {
          for (const { known } of downs) known.connection = lost(known.connection)
        }).pipe(Effect.andThen(releaseHeld(downs)), Effect.andThen(tellWhatWasHeld)),
      })
    })

  /** The times a check for a message saying the watcher is down is set for,
   * so the watches one failure lets down share one check. */
  const checksDue = new Set<number>()

  /** Tell the session of the beads the watcher cannot watch once one of them
   * falls due at `due`, with one check for every watch due then. */
  const tellDownOnceDue = (due: number) =>
    Effect.suspend(() => {
      if (checksDue.has(due)) return Effect.void
      checksDue.add(due)
      return inAMinute(
        tellDownAt(due).pipe(Effect.ensuring(Effect.sync(() => checksDue.delete(due)))),
      )
    })

  /** Tell the session what waited for a message about the outage to reach
   * it or be lost: each bead that fell due meanwhile, and that the watcher is
   * back. */
  const tellWhatWasHeld: Effect.Effect<void> = Effect.suspend(() =>
    Effect.flatMap(steadyNow, tellDownAt).pipe(Effect.andThen(tellBackOnceAllAre)),
  )

  /** What changed in `bead` since the session was last told of it, or since
   * it was first heard of where it was first heard while its news was held
   * back, with each comment held meanwhile. */
  const takeHeld = (bead: Bead, known: Known) => {
    const { standing, held } = known
    known.held = undefined
    const told = known.told ?? held?.from
    const heard = heardOf(standing)
    if (told === undefined || heard === undefined) return undefined
    if (held === undefined) return newsOf(bead, told, heard, [])
    return newsTelling(bead, told, heard, [
      ...standingChangesFrom(told, heard),
      ...heldCommentLines(bead, told, held),
    ])
  }

  /** Tell the session what each of `downs` it still watches heard while the
   * message saying it was down held its news back, where that message was
   * lost and no message saying the watcher is back is owed to carry it,
   * whether or not the watcher is watching the bead now. */
  const releaseHeld = (
    downs: readonly { readonly bead: Bead; readonly known: Known }[],
  ): Effect.Effect<void> =>
    Effect.forEach(
      downs,
      ({ bead, known }) =>
        Effect.suspend(() => {
          if (watches.get(keyOf(bead))?.known !== known || owesBack(known.connection)) {
            return Effect.void
          }
          const said = takeHeld(bead, known)
          const telling =
            said === undefined
              ? Effect.void
              : Queue.offer(news, { ...said, told: keepTold(known, heardOf(known.standing)) })
          return telling.pipe(Effect.andThen(letGoOnceSettled(bead, known)))
        }),
      { discard: true },
    )

  /** Once every bead the session was told is down is back, tell the session
   * so in one message, with what changed in each since it was last told, and
   * let go of each it is done with. */
  const tellBackOnceAllAre: Effect.Effect<void> = Effect.suspend(() => {
    const back = backNow(
      new Map([...watches.values()].map((watch) => [watch, watch.known.connection])),
    )
    if (back.length === 0) return Effect.void
    const changed = back.flatMap(({ bead, known }) => {
      known.connection = toldBack(known.connection)
      const said = takeHeld(bead, known)
      return said === undefined ? [] : [said]
    })
    const heard = back.map(({ known }) => [known, heardOf(known.standing)] as const)
    return Queue.offer(news, {
      ...watcherBack(changed),
      told: Effect.forEach(heard, ([known, now]) => keepTold(known, now), { discard: true }),
    }).pipe(Effect.andThen(Effect.suspend(() => letGo(back.filter(doneWith)))))
  })

  /** Each project whose tracker the watcher cannot reach, why, whether it
   * has been a minute, and whether the session has been told. */
  const unreachable = new Map<string, { why: Unreachable; due: boolean; told: boolean }>()

  /** Tell the session of the outage in `project` once it has been a minute
   * and the session keeps a watch there, where it has not been told. */
  const tellUnreachable = (project: ProjectName) =>
    Effect.suspend(() => {
      const outage = unreachable.get(project)
      const beads = [...watches.values()]
        .filter((watch) => isAccepted(watch) && watch.bead.project === project)
        .map(({ bead }) => bead)
      if (outage === undefined || !outage.due || outage.told || beads.length === 0) {
        return Effect.void
      }
      outage.told = true
      return tell(
        trackerUnreachable(project, outage.why, beads),
        Effect.sync(() => {
          outage.told = false
        }),
      )
    })

  const trackerIn = (freshness: Freshness, project: ProjectName) =>
    Effect.gen(function* () {
      const why = freshness.tracker === 'ok' ? undefined : freshness.tracker.unreachable
      const known = unreachable.get(project)
      if (why === undefined) {
        unreachable.delete(project)
        if (known?.told) yield* tell(trackerBack(project))
        return
      }
      if (known !== undefined) {
        known.why = why
        return
      }
      const outage = { why, due: false, told: false }
      unreachable.set(project, outage)
      yield* inAMinute(
        Effect.suspend(() => {
          if (unreachable.get(project) !== outage) return Effect.void
          outage.due = true
          return tellUnreachable(project)
        }),
      )
    })

  /** Watch `bead`. It is not an Effect, so a caller that finds the bead
   * unwatched starts it before any other call can look. */
  const start = (bead: Bead, acceptance: Acceptance, asked: boolean, told?: Told) => {
    const known: Known = {
      standing: told ?? { is: 'unheard' },
      told,
      connection: connecting,
      held: undefined,
    }
    const firstHeard = Deferred.makeUnsafe<void>()
    const goDown = ({ why, at }: LetDown) =>
      Effect.gen(function* () {
        const was = known.connection
        known.connection = wentDown(was, why, at)
        if (known.connection === was) return
        yield* tellDownOnceDue(at + Duration.toMillis(timing.quietFor))
      })
    const hearBatch = (batch: Batch) =>
      Effect.gen(function* () {
        if (known.connection.is !== 'down' || answersForTheBead(batch)) {
          known.connection = answered(known.connection)
        }
        if (batch.is === 'answer') yield* trackerIn(batch.freshness, bead.project)
        const said = yield* takeIn(batch, bead, known)
        if (!owesBack(known.connection)) {
          if (said !== undefined) yield* Queue.offer(news, said)
          return
        }
        if (said?.block.is === 'refusal') yield* Queue.offer(news, said)
        yield* tellBackOnceAllAre
      }).pipe(Effect.andThen(letGoOnceSettled(bead, known)))
    const hear = (heard: Heard) =>
      Result.match(heard, { onSuccess: hearBatch, onFailure: goDown }).pipe(
        Effect.andThen(Deferred.succeed(firstHeard, undefined)),
      )
    const connection = withTheWatcher(theWatcher.bead(bead).pipe(Stream.runForEach(hear)))
    const watch: Watch = {
      bead,
      known,
      acceptance,
      asked,
      firstHeard,
      connection,
    }
    watches.set(keyOf(bead), watch)
    return watch
  }

  const forget = (watch: Watch) => {
    if (watches.get(keyOf(watch.bead)) === watch) watches.delete(keyOf(watch.bead))
  }

  const stop = (watch: Watch) =>
    Effect.sync(() => {
      forget(watch)
      const { project } = watch.bead
      if (![...watches.values()].some(({ bead }) => bead.project === project)) {
        unreachable.delete(project)
      }
    }).pipe(
      Effect.andThen(Fiber.interrupt(watch.connection)),
      Effect.andThen(Deferred.succeed(watch.firstHeard, undefined)),
      Effect.andThen(tellBackOnceAllAre),
    )

  const acceptedWatches = () => [...watches.values()].filter(isAccepted)

  /** Make the session's file keep `kept`. A caller holds a `keeping`
   * permit. */
  const write = (kept: readonly Watch[]) =>
    Effect.suspend(() => {
      const path = file
      if (path === undefined) return Effect.void
      const beads = kept.map(({ bead: { project, id }, known, asked }) => ({
        project,
        id,
        told: known.told,
        ...(asked ? {} : { held: true as const }),
      }))
      const written = `${path}.new`
      return fs.makeDirectory(directory, { recursive: true }).pipe(
        Effect.andThen(Schema.encodeEffect(KeptWatches)(beads)),
        Effect.flatMap((encoded) => fs.writeFileString(written, encoded)),
        Effect.andThen(fs.rename(written, path)),
      )
    })

  const persist = keeping.withPermit(Effect.suspend(() => write(acceptedWatches())))

  /** Accept `watch` once the session's file keeps it, or fail with why it is
   * not watched. Calls watching the same bead together share one answer, so
   * nothing between reading `acceptance` and installing the answer yields. */
  const accept = (watch: Watch): Effect.Effect<void, Refusal> =>
    Effect.gen(function* () {
      const unwatched = refuse(`${named(watch.bead)} was unwatched before the watcher answered.`)
      if (watches.get(keyOf(watch.bead)) !== watch) return yield* unwatched
      const { acceptance } = watch
      if (acceptance.is === 'accepted') return
      if (acceptance.is === 'accepting') return yield* Deferred.await(acceptance.answer)
      const answer = Deferred.makeUnsafe<void, Refusal>()
      watch.acceptance = { is: 'accepting', answer }
      const accepted = yield* keeping
        .withPermit(
          Effect.gen(function* () {
            if (watches.get(keyOf(watch.bead)) !== watch) return yield* unwatched
            const kept = yield* Effect.result(
              write([...watches.values()].filter((kept) => isAccepted(kept) || kept === watch)),
            )
            if (Result.isSuccess(kept)) {
              watch.acceptance = { is: 'accepted' }
              yield* Effect.flatMap(steadyNow, tellDownAt)
              return yield* tellUnreachable(watch.bead.project)
            }
            forget(watch)
            return yield* refuse(
              `${named(watch.bead)} is not watched, because the watch could not be kept: ${kept.failure.message}.`,
            )
          }),
        )
        .pipe(
          Effect.tapError(() => stop(watch)),
          Effect.exit,
        )
      yield* Deferred.done(answer, accepted)
      return yield* accepted
    })

  /** Move a kept file that could not be read out of the way of the next
   * write, and tell the session its watches are gone. */
  const setAside = (path: string, why: string) =>
    Effect.gen(function* () {
      const aside = `${path}.unreadable-${yield* Clock.currentTimeMillis}`
      const moved = yield* fs.rename(path, aside).pipe(
        Effect.match({
          onSuccess: () => aside,
          onFailure: (unmoved) => ({ unmoved: unmoved.message }),
        }),
      )
      yield* tell(keptUnreadable(why, moved))
    })

  /** Watch again what the session `id` watched, and keep what is watched now
   * under `id`. */
  const restore = (id: SessionId) =>
    Effect.gen(function* () {
      file = undefined
      const path = join(directory, `${id}.json`)
      const kept = yield* fs.readFileString(path).pipe(
        Effect.flatMap(Schema.decodeEffect(KeptWatches)),
        Effect.catchReason('PlatformError', 'NotFound', () => Effect.succeed([])),
        Effect.catch((unread) => Effect.as(setAside(path, unread.message), [])),
      )
      for (const { told: lastTold, held, project, id } of kept) {
        const bead = { project, id }
        const asked = held !== true
        const watching = watches.get(keyOf(bead))
        if (watching === undefined) start(bead, { is: 'accepted' }, asked, lastTold)
        else watching.asked ||= asked
      }
      file = path
      const unkept = Arr.differenceWith((one: Bead, other: Bead) => keyOf(one) === keyOf(other))(
        acceptedWatches().map(({ bead }) => bead),
        kept,
      )
      if (unkept.length === 0) return
      yield* persist.pipe(
        Effect.catch((unkeptBecause) => tell(watchesUnkept(unkeptBecause.message, unkept))),
      )
    })

  /** Each project's beads as the watch on every project last heard them. */
  const rows = new Map<ProjectName, Map<BeadId, Row>>()
  /** The beads the work the session holds asks it to watch. */
  let wanted = new Set<string>()
  let following: Fiber.Fiber<void> | undefined

  /** Stop watching the beads the session no longer holds and did not ask
   * for, and keep that. Stopping is forked, because the fiber letting a bead
   * go can be the bead's own watch. */
  const letGo = (gone: readonly Watch[]) =>
    gone.length === 0
      ? Effect.void
      : Effect.forEach(gone, stop, { discard: true }).pipe(
          Effect.andThen(Effect.ignore(persist)),
          Effect.forkIn(scope),
        )

  /** Whether the session is done with a watch it did not ask for: the work
   * it holds no longer asks for the bead, and either the bead's own watch
   * has heard it close or go, or the watch on every project has heard it
   * open and the bead's own watch has heard the status that watch heard.
   * The bead is let go only once its own watch has said so, and the session
   * has been told the watcher is back where it was told it is down, so the
   * session is told of the change of status that came with letting it go. */
  const doneWith = ({ bead, asked, known: { standing, connection } }: Watch) => {
    if (asked || wanted.has(keyOf(bead)) || owesBack(connection)) return false
    if (standing.is === 'gone' || (standing.is === 'bead' && standing.status === 'closed')) {
      return true
    }
    const row = rows.get(bead.project)?.get(bead.id)
    if (row === undefined || row.status === 'closed') return false
    return standing.is === 'refused' || (standing.is === 'bead' && standing.status === row.status)
  }

  const letGoOnceSettled = (bead: Bead, known: Known) =>
    Effect.suspend(() => {
      const watch = watches.get(keyOf(bead))
      return watch?.known === known && doneWith(watch) ? letGo([watch]) : Effect.void
    })

  /** Watch each bead the work held asks for, and let go of each the session
   * is done with. */
  const followWork = (key: string, held: SessionId) =>
    Effect.suspend(() => {
      const work = workHeld(rows, key, held)
      wanted = new Set(work.map(keyOf))
      const started = work.filter((bead) => {
        if (watches.has(keyOf(bead))) return false
        start(bead, { is: 'accepted' }, false)
        return true
      })
      const gone = [...watches.values()].filter(doneWith)
      if (gone.length > 0) return letGo(gone)
      return started.length > 0 ? Effect.ignore(persist) : Effect.void
    })

  const hearWork = (key: string, held: SessionId) => (heard: Heard) =>
    Effect.suspend(() => {
      if (Result.isFailure(heard)) {
        rows.clear()
        return Effect.void
      }
      const batch = heard.success
      if (batch.is === 'refused') return Effect.void
      for (const said of batch.lines) {
        const beads = rows.get(said.project) ?? new Map<BeadId, Row>()
        rows.set(said.project, beads)
        if (said.line === 'bead') beads.set(said.row.id, said.row)
        if (said.line === 'gone') beads.delete(said.id)
      }
      return followWork(key, held)
    })

  /** Watch every project for the work `held` holds, in place of the session
   * it held before. */
  const followWorkHeldBy = (held: SessionId) =>
    Effect.gen(function* () {
      const was = following
      following = undefined
      if (was !== undefined) yield* Fiber.interrupt(was)
      rows.clear()
      const key = yield* sessionKey.read.pipe(Effect.option)
      if (Option.isNone(key)) return
      following = withTheWatcher(
        theWatcher.everyProject.pipe(Stream.runForEach(hearWork(key.value, held))),
      )
    })

  /** The project of the one bead the watcher has with `id`. */
  const projectHolding = (id: BeadId): Effect.Effect<ProjectName, Refusal> =>
    Effect.gen(function* () {
      const listed = yield* projects.list.pipe(Effect.result)
      if (Result.isFailure(listed)) {
        return yield* refuse(
          `The project holding ${id} cannot be found, because ${whyDown(listed.failure)}. Name its project.`,
        )
      }
      const asked = yield* Fiber.join(withTheWatcher(askAbout(id, listed.success))).pipe(
        Effect.result,
      )
      if (Result.isFailure(asked)) {
        return yield* refuse(
          `${theWatcherNamed(asked.failure.why)} is down, so the project holding ${id} cannot be found: ${whyDown(asked.failure.why)}. Name its project to watch it from when the watcher answers.`,
        )
      }
      const answers = [...asked.success]
      const answered = (...tags: ProjectAnswer['_tag'][]) =>
        answers.filter(([, answer]) => tags.includes(answer._tag)).map(([project]) => project)
      const holders = answered('Holds')
      const unread = answered('NotReadYet', 'Unanswered')
      const refused = answers.flatMap(([project, answer]) =>
        answer._tag === 'Refused' ? [`${project} (${answer.reason})`] : [],
      )
      if (holders.length <= 1 && refused.length > 0) {
        return yield* refuse(
          `The watcher refused to look in ${refused.join(', ')}, so it cannot say which project holds ${id}. Name its project.`,
        )
      }
      const unreachable = answers.flatMap(([project, answer]) =>
        answer._tag === 'Unreachable' ? [`${project} (${answer.reason})`] : [],
      )
      if (holders.length <= 1 && unreachable.length > 0) {
        return yield* refuse(
          `The watcher cannot reach ${unreachable.join(', ')}, so it cannot say which project holds ${id}. Name its project.`,
        )
      }
      if (holders.length <= 1 && unread.length > 0) {
        const them = unread.join(', ')
        return yield* refuse(
          `The watcher has not read ${them} yet, so it cannot say which project holds ${id}. Name its project.`,
        )
      }
      if (holders.length === 1 && holders[0] !== undefined) {
        return holders[0]
      }
      if (holders.length === 0) {
        return yield* refuse(`No project the watcher reads holds ${id}. Name its project.`)
      }
      return yield* refuse(
        `${id} is held by more than one project: ${holders.join(', ')}. Name its project.`,
      )
    })

  return {
    news: Stream.fromQueue(news),

    learn: (given) =>
      learning.withPermit(
        Effect.gen(function* () {
          if (given === undefined || given === (yield* SubscriptionRef.get(session))) return
          yield* SubscriptionRef.set(session, given)
          yield* restore(given)
          yield* followWorkHeldBy(given)
        }),
      ),

    watch: (id, project) =>
      Effect.gen(function* () {
        const bead = { project: project ?? (yield* projectHolding(id)), id }
        const watch = watches.get(keyOf(bead)) ?? start(bead, { is: 'unaccepted' }, true)
        yield* Deferred.await(watch.firstHeard)
        if (watch.acceptance.is === 'unaccepted') {
          yield* watchable(watch).pipe(
            Effect.tapError(() =>
              Effect.gen(function* () {
                if (watches.get(keyOf(bead)) === watch) yield* stop(watch)
                yield* Effect.ignore(persist)
              }),
            ),
          )
        }
        yield* accept(watch)
        if (!watch.asked) {
          watch.asked = true
          yield* Effect.ignore(persist)
        }
        const { connection, standing } = watch.known
        const down = downBecause(connection)
        if (down === undefined) {
          return told(`Watching ${named(bead)}: ${describe(watch)}.`)
        }
        if (standing.is === 'unheard') {
          return told(`Watching ${named(bead)} from when the watcher answers. ${isDown(down)}`)
        }
        return told(`Watching ${named(bead)}: ${describe(watch)}, as last known. ${isDown(down)}`)
      }).pipe(answering),

    unwatch: (id, project) =>
      Effect.gen(function* () {
        const matching = [...watches.values()].filter(
          ({ bead }) => bead.id === id && (project === undefined || bead.project === project),
        )
        const [only] = matching
        if (only === undefined) {
          return yield* refuse(
            `This session does not watch ${project === undefined ? id : named({ project, id })}.`,
          )
        }
        if (matching.length > 1) {
          return yield* refuse(
            `This session watches ${id} in more than one project: ${matching.map(({ bead }) => bead.project).join(', ')}. Name its project.`,
          )
        }
        if (wanted.has(keyOf(only.bead))) {
          only.asked = false
          yield* Effect.ignore(persist)
          return told(
            `${named(only.bead)} stays watched while it is part of the work this session holds.`,
          )
        }
        yield* keeping.withPermit(
          Effect.suspend(() => write(acceptedWatches().filter((watch) => watch !== only))).pipe(
            Effect.catch((unkept) =>
              refuse(
                `${named(only.bead)} is still watched, because stopping the watch could not be kept: ${unkept.message}.`,
              ),
            ),
            Effect.andThen(Effect.sync(() => forget(only))),
          ),
        )
        yield* stop(only)
        return told(`Stopped watching ${named(only.bead)}.`)
      }).pipe(answering),

    watching: Effect.sync(() => {
      const all = [...watches.values()]
      if (all.length === 0) return told('This session watches no beads.')
      const down = latestDown(all.map(({ known }) => known.connection))
      const answered = all.some(({ known }) => known.connection.is === 'answering')
      return told(
        [
          down !== undefined
            ? `${isDown(down)} Each bead's status is the last one known.`
            : answered
              ? 'The watcher is answering.'
              : "The watcher has not answered yet. Each bead's status is the last one known.",
          ...all.map((watch) => `- ${named(watch.bead)}: ${describe(watch)}`),
        ].join('\n'),
      )
    }),
  }
})
