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
 * told, and how many more comments arrived whose text it is not told. */
export interface BeadNews {
  readonly before: Told
  readonly now: Told
  readonly comments: readonly Comment[]
  readonly uncarried: number
}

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

/** The news of a batch from `before` to `now` carrying `comments`, which
 * tells no comment where the bead goes from its tracker or comes back. */
const newsOfBatch = (before: Told, now: Told, comments: readonly Comment[]): BeadNews => ({
  before,
  now,
  comments: before.is === 'gone' || now.is === 'gone' ? [] : comments,
  uncarried: uncarriedOf(countedSince(countOf(before), now), comments.length),
})

/** What the session is to have been told of a bead once a batch takes it
 * from `before` to `after` with `comments`, where the session was `told` it,
 * and the news for the session where it is told live and something it acts
 * on changed. Where news of the bead is `holding` back, the batch is left for
 * the message that carries that news, and a bead first heard then is kept as
 * what the session was told. */
export const hear = (
  told: Told | undefined,
  before: Told | undefined,
  after: Told | undefined,
  comments: readonly Comment[],
  holding: boolean,
): { readonly told: Told | undefined; readonly news: BeadNews | undefined } => {
  if (holding) return { told: told ?? before ?? after, news: undefined }
  const news =
    before === undefined || after === undefined ? undefined : newsOfBatch(before, after, comments)
  if (news !== undefined && isNews(news)) return { told, news }
  const keep = Equal.equals(told, before) && !Equal.equals(before, after)
  return { told: keep ? after : told, news: undefined }
}

/** What the session is to be told of a bead whose news was held back, now
 * that it is `heard` as it stands, where the session was `told` it: what
 * changed since. */
export const release = (told: Told | undefined, heard: Told | undefined) => {
  if (told === undefined || heard === undefined) return undefined
  const news = newsOfBatch(told, heard, [])
  return isNews(news) ? news : undefined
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
  news.uncarried > 0

/** What the session is told of `news`, line by line: a status, readiness,
 * the bead going or coming back, and comments. */
export const linesOf = (news: BeadNews): string[] => {
  const { before, now, comments, uncarried } = news
  const more = comments.length > 0
  const uncarriedLine =
    uncarried === 0
      ? []
      : [
          `${uncarried} ${more ? 'more ' : ''}${plural(uncarried, 'comment', 'comments')} arrived. Read ${plural(uncarried, 'it', 'them')} with bd.`,
        ]
  return [
    ...standingChangesFrom(before, now),
    ...comments.map(({ author, text }) => `${quoted(author)} commented: ${quoted(text)}`),
    ...uncarriedLine,
  ]
}
