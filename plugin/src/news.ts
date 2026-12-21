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
 * session would have been told them. */
export interface Held {
  /** The comment count of the last bead line heard with one, counting from
   * what the session was last told. */
  readonly counted: number | undefined
  /** Each comment whose text was heard, but for the oldest dropped to keep
   * `heldCommentsKept`, and how many those were. */
  readonly comments: readonly Comment[]
  readonly dropped: number
  /** How many comments the count gave whose text has not been heard. */
  readonly uncarried: number
  /** How many of those were counted on the connection the bead is on, so
   * that the watcher may yet send their text. It sends no text for a comment
   * made before a connection opened. */
  readonly textDue: number
  /** How many texts were heard since the last count, of comments the next
   * count will give. */
  readonly ahead: number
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

/** The bead's comment count, where it gives one. */
const countOf = (told: Told) => (told.is === 'bead' ? told.comments : undefined)

/** How many comments the count gives beyond `from`, the count before, where
 * both give one. */
const countedSince = (from: number | undefined, now: Told) => {
  const count = countOf(now)
  return from === undefined || count === undefined ? undefined : count - from
}

/** How many of `gained` comments the count gave arrived beyond the `carried`
 * whose text the session is told, or none where the count gave none. */
const uncarriedOf = (gained: number | undefined, carried: number) =>
  Math.max(0, (gained ?? carried) - carried)

/** The news of a batch from `before` to `now` carrying `comments`. */
const newsOfBatch = (before: Told, now: Told, comments: readonly Comment[]): BeadNews => ({
  before,
  now,
  comments,
  dropped: 0,
  uncarried: uncarriedOf(countedSince(countOf(before), now), comments.length),
})

/** Keep the comments the session would have been told live of a batch that
 * took the bead to `after`, counting from `from` where nothing is held yet. The watcher sends a comment's text with
 * the count that gives it or after it, so a text beyond what a count gave is
 * late, and pays for a comment counted without one on its connection where
 * there is one. A text heard where the bead has gone is taken as one of a
 * comment the next count gives. */
const hold = (
  held: Held | undefined,
  from: Told,
  after: Told,
  comments: readonly Comment[],
): Held => {
  const was = held ?? {
    counted: countOf(from),
    comments: [],
    dropped: 0,
    uncarried: 0,
    textDue: 0,
    ahead: 0,
  }
  const kept = [...was.comments, ...comments]
  const over = Math.max(0, kept.length - heldCommentsKept)
  const texts = { comments: kept.slice(over), dropped: was.dropped + over }
  const count = countOf(after)
  const carried = was.ahead + comments.length
  if (count === undefined) return { ...was, ...texts, ahead: carried }
  if (was.counted === undefined) return { ...was, ...texts, counted: count, ahead: 0 }
  const gained = Math.max(0, count - was.counted)
  const untexted = uncarriedOf(gained, carried)
  const late = Math.min(Math.max(0, carried - gained), was.textDue)
  return {
    ...texts,
    counted: count,
    uncarried: was.uncarried + untexted - late,
    textDue: was.textDue + untexted - late,
    ahead: 0,
  }
}

/** What is kept of a bead once its connection is down. The watcher sends no
 * text for a comment counted on another connection. */
export const connectionDown = (hearing: Hearing): Hearing =>
  hearing.held === undefined ? hearing : { ...hearing, held: { ...hearing.held, textDue: 0 } }

/** What is kept of a bead once a batch takes it from `before` to `after`
 * with `comments`, and the news for the session where it is told live and
 * something it acts on changed. Where news of the bead is `holding` back,
 * the batch is held for the message that carries that news, and a bead first
 * heard then is kept as what the session was told. Holding counts from the
 * bead as last heard, which is what the session believes once each message
 * on its way has reached it. */
export const hear = (
  hearing: Hearing,
  before: Told | undefined,
  after: Told | undefined,
  comments: readonly Comment[],
  holding: boolean,
): { readonly hearing: Hearing; readonly news: BeadNews | undefined } => {
  if (holding) {
    const told = hearing.told ?? before ?? after
    const from = before ?? told
    if (from === undefined || after === undefined) return { hearing, news: undefined }
    return { hearing: { told, held: hold(hearing.held, from, after, comments) }, news: undefined }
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
  const { told, held } = hearing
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
          uncarried: held.uncarried,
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
