// What a session is told of the changes to a bead it watches, as each batch
// is heard and while news of the bead is held back. `docs/design.md`'s *What
// wakes the session* is the design.

import { Equal, Schema } from 'effect'
import { CommentCount, StatusWord } from './watcher'

export const Told = Schema.Union([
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
export type Told = typeof Told.Type

/** A comment whose text the watcher sent. */
export interface Comment {
  readonly author: string
  readonly text: string
}

/** What one message tells the session of a bead: its change from `before`,
 * what the session was last told, to `now`, each comment whose text it is
 * told, how many of the oldest texts were not kept, and how many more
 * comments arrived whose text it is not told. */
export interface BeadNews {
  readonly before: Told
  readonly now: Told
  readonly comments: readonly Comment[]
  readonly dropped: number
  readonly uncarried: number
}

/** The comments heard on a bead while news of it was held back, as the
 * session would have been told them: the bead as it was heard when holding
 * began, each comment whose text was heard, how many more its count says
 * arrived, and how many of the oldest texts were dropped to keep
 * `heldCommentsKept`. */
export interface Held {
  readonly from: Told
  readonly comments: readonly Comment[]
  readonly uncarried: number
  readonly dropped: number
}

/** What is kept of a watched bead between batches: what the session was last
 * told of it, and the comments held while its news is held back. */
export interface Hearing {
  readonly told: Told | undefined
  readonly held: Held | undefined
}

/** The most comments on a bead whose text is kept while news of it is held
 * back from the session. A message telling the rest says how many earlier
 * ones were dropped. */
export const heldCommentsKept = 50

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

/** The news of a batch from `before` to `now` carrying `comments`. */
const newsOfBatch = (before: Told, now: Told, comments: readonly Comment[]): BeadNews => ({
  before,
  now,
  comments,
  dropped: 0,
  uncarried: uncarriedBy(before, now, comments.length),
})

/** Keep the comments the session would have been told live of a batch that
 * took the bead from `before` to `after`. */
const hold = (
  held: Held | undefined,
  before: Told | undefined,
  after: Told | undefined,
  comments: readonly Comment[],
): Held | undefined => {
  const from = before ?? after
  if (from === undefined) return held
  const was = held ?? { from, comments: [], uncarried: 0, dropped: 0 }
  const counted =
    before === undefined || after === undefined
      ? was.uncarried
      : Math.max(
          0,
          was.uncarried +
            uncarriedBy(before, after, comments.length) -
            carriedLateBy(before, after, comments.length),
        )
  const kept = [...was.comments, ...comments]
  const over = Math.max(0, kept.length - heldCommentsKept)
  return {
    from: was.from,
    comments: kept.slice(over),
    uncarried: counted,
    dropped: was.dropped + over,
  }
}

/** What is kept of a bead once a batch takes it from `before` to `after`
 * with `comments`, and the news for the session where it is told live and
 * something it acts on changed. Where news of the bead is `holding` back,
 * the batch is held for the message that carries that news. */
export const hear = (
  hearing: Hearing,
  before: Told | undefined,
  after: Told | undefined,
  comments: readonly Comment[],
  holding: boolean,
): { readonly hearing: Hearing; readonly news: BeadNews | undefined } => {
  if (holding) {
    return {
      hearing: { ...hearing, held: hold(hearing.held, before, after, comments) },
      news: undefined,
    }
  }
  const news =
    before === undefined || after === undefined ? undefined : newsOfBatch(before, after, comments)
  if (news !== undefined && isNews(news)) return { hearing, news }
  const keep = Equal.equals(hearing.told, before) && !Equal.equals(before, after)
  return { hearing: keep ? { ...hearing, told: after } : hearing, news: undefined }
}

/** What the session is to be told of a bead whose news was held back, now
 * that it is `heard` as it stands: what changed since it was last told of
 * it, with each comment held meanwhile. */
export const release = (
  hearing: Hearing,
  heard: Told | undefined,
): { readonly hearing: Hearing; readonly news: BeadNews | undefined } => {
  const { held } = hearing
  const told = hearing.told ?? held?.from
  const kept = { ...hearing, held: undefined }
  if (told === undefined || heard === undefined) return { hearing: kept, news: undefined }
  const news =
    held === undefined
      ? newsOfBatch(told, heard, [])
      : {
          before: told,
          now: heard,
          comments: held.comments,
          dropped: held.dropped,
          uncarried: uncarriedBy(told, held.from, 0) + held.uncarried,
        }
  return { hearing: kept, news: isNews(news) ? news : undefined }
}

/** Text a tracker's writer chose, on one line in quotes, so it cannot pass
 * for a line of the message. */
export const quoted = (text: string) => JSON.stringify(text)

const plural = (count: number, one: string, many: string) => (count === 1 ? one : many)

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

/** Whether `news` tells the session anything. */
const isNews = (news: BeadNews) =>
  standingChangesFrom(news.before, news.now).length > 0 ||
  news.comments.length > 0 ||
  news.dropped > 0 ||
  news.uncarried > 0

/** What the session is told of `news` of the bead `named`, line by line: a
 * status, readiness, the bead going or coming back, and comments. */
export const linesOf = (named: string, news: BeadNews): string[] => {
  const { before, now, comments, dropped, uncarried } = news
  const droppedLine =
    dropped === 0
      ? []
      : [
          `${dropped} earlier ${plural(dropped, 'comment', 'comments')} on ${named} ${plural(dropped, 'was', 'were')} not kept. Read ${plural(dropped, 'it', 'them')} with bd.`,
        ]
  const more = comments.length + dropped > 0
  const uncarriedLine =
    uncarried === 0
      ? []
      : [
          `${uncarried} ${more ? 'more ' : ''}${plural(uncarried, 'comment', 'comments')} arrived. Read ${plural(uncarried, 'it', 'them')} with bd.`,
        ]
  return [
    ...standingChangesFrom(before, now),
    ...droppedLine,
    ...comments.map(({ author, text }) => `${quoted(author)} commented: ${quoted(text)}`),
    ...uncarriedLine,
  ]
}
