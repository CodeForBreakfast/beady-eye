import { expect, test } from 'bun:test'
import { Schema } from 'effect'
import {
  type BeadNews,
  type Comment,
  connectionDown,
  type Hearing,
  hear,
  release,
  type Told,
} from './news'
import { seeded } from './seeded'
import { StatusWord } from './watcher'

const statuses = ['open', 'in_progress', 'blocked', 'closed'].map((status) =>
  Schema.decodeSync(StatusWord)(status),
)

/** The bead as it stands in its tracker. Its comments are numbered from one,
 * in the order they were made. */
interface Bead {
  exists: boolean
  status: StatusWord
  ready: boolean
  comments: number
}

const standingOf = (bead: Bead): Told =>
  bead.exists
    ? {
        is: 'bead',
        title: 'the daily wallpaper timer calls dms',
        status: bead.status,
        ready: bead.ready,
        comments: bead.comments,
      }
    : { is: 'gone' }

const commentNumbered = (number: number): Comment => ({
  author: 'Mira Vance',
  text: `comment ${number}`,
})

const numberOf = ({ text }: Comment) => Number(text.slice('comment '.length))

const sameStanding = (one: Told | undefined, other: Told | undefined) =>
  one?.is === 'gone' || other?.is === 'gone' || one === undefined || other === undefined
    ? one?.is === other?.is
    : one.status === other.status && one.ready === other.ready

const describe = (told: Told | undefined) =>
  told === undefined ? 'nothing' : told.is === 'gone' ? 'gone' : `${told.status}, ${told.ready}`

/** A watched bead and a session, driven as the plugin drives them. The
 * watcher sends a comment's text only on the connection it was made under,
 * after the batch counting it where the journal lags or will not answer, and
 * never where the project keeps no journal. News of the bead is held back
 * while a message saying the watcher is down is on its way or has reached
 * the session, until the session is told the watcher is back or the only
 * such message is lost. Messages reach the session in the order they were
 * sent, some time after. A server started again keeps only what the session
 * was told. Every message is checked against what the session already
 * believes and the comments the bead has been given. Each comment is to
 * reach the session once, as its text or within a count, except that a text
 * whose count reached the session first is still told, a late text of a
 * comment the count covers may leave a new one uncounted, a text heard where
 * the bead has gone may be told within a count as well, and a session told
 * the bead has gone counts its comments again from the next bead line. */
const aSession = (seed: number, random: () => number, outage: boolean) => {
  const journal = random() < 0.75
  const bead: Bead = { exists: true, status: statuses[0] as StatusWord, ready: false, comments: 0 }
  const history: string[] = []
  const fail = (what: string) => {
    throw new Error(`seed ${seed}: ${what}, after: ${history.join('; ')}`)
  }

  /** What the plugin keeps of the bead. A watch kept from before an outage
   * starts with the bead as the session was told it. */
  let hearing: Hearing = outage
    ? { told: undefined, held: undefined }
    : { told: standingOf(bead), held: undefined }
  let standing: Told | undefined = hearing.told
  let connected = !outage
  /** Whether the bead has answered on the connection it is on. */
  let answered = connected
  /** The last comment whose text the connection could still send, so that
   * comments made before the connection opened are never sent. */
  let textedUpTo = 0
  let down: 'none' | 'pending' | 'sent' = 'none'
  /** Whether a message saying the watcher is down reached the session in
   * this outage, so that losing a later one leaves the news held back. */
  let reachedInOutage = false

  /** What the session believes of the bead: what it was last told, or what
   * the plugin first heard of it where it was watched from when the watcher
   * answers. */
  let believed: Told | undefined = hearing.told
  /** What the session will believe once each message on its way reaches
   * it. Comments are counted in the order messages are sent, so the counts
   * below follow it. */
  let toBelieve: Told | undefined = hearing.told
  /** Each message on its way to the session, oldest first: the news it
   * tells, or the bead as a message saying the watcher is back keeps it. */
  const onItsWay: { readonly news: BeadNews | undefined; readonly keeps: Told | undefined }[] = []
  /** The last comment the session's count of comments covers, where it
   * counts them. A session that believes the bead gone counts them again from
   * the next bead line this server hears. */
  let covered: number | undefined = outage ? undefined : 0
  /** The comment count of the latest bead line this server has heard. A
   * server started again has heard none but what the session was told. */
  let latestCount = 0
  /** The comments whose text the session has been told. */
  const texted = new Set<number>()
  /** The counted comments whose text arrived where the bead had gone. The
   * plugin cannot tell such a text from one of a comment the next count
   * gives, so it may tell the comment within a count as well. */
  const lateWhereGone = new Set<number>()

  /** The session is sent `news`, which must tell each comment it will not
   * have been told of exactly once, as its text or within a count, but for
   * the two kinds of late text named below. */
  const tell = (news: BeadNews) => {
    const carried = news.comments.map(numberOf)
    for (const number of carried) {
      if (texted.has(number)) fail(`the text of comment ${number} was told twice`)
    }
    const owed: number[] = []
    for (let number = (covered ?? latestCount) + 1; number <= latestCount; number++) {
      if (!texted.has(number) && !carried.includes(number)) owed.push(number)
    }
    /** Each late text heard where the bead had gone may be told within a
     * count as well, since the plugin cannot tell it from one of a comment
     * the next count gives. */
    const toldTwiceWhereGone = [...lateWhereGone].filter(
      (number) => number > (covered ?? latestCount) && number <= latestCount,
    ).length
    /** Each late text of a comment the session's count already covers may
     * leave a new comment uncounted, since a text carries no comment number.
     * While news is held back, that is a text the journal sent late for the
     * bead line the count began from on that connection. On the live path, it
     * is any late text, because a live batch counts the comments it gives less
     * every text it carries. */
    const uncountedForLateTexts = carried.filter((number) => number <= (covered ?? 0)).length
    const counted = news.uncarried + news.dropped
    if (
      counted < owed.length - uncountedForLateTexts ||
      counted > owed.length + toldTwiceWhereGone
    ) {
      fail(
        `the session was told ${news.uncarried + news.dropped} comments arrived without their text, where comments ${owed.join(', ') || 'none'} had not been told`,
      )
    }
    for (const number of carried) texted.add(number)
    lateWhereGone.clear()
    toBelieve = news.now
    covered = news.now.is === 'bead' ? latestCount : undefined
    onItsWay.push({ news, keeps: news.now })
    history.push(`sent ${describe(news.now)}, ${carried.length} texts, ${news.uncarried} more`)
  }

  /** The oldest message on its way reaches the session, and must be of a
   * change from what it believes. */
  const deliver = () => {
    const message = onItsWay.shift()
    if (message === undefined) return
    const { news, keeps } = message
    if (news !== undefined && !sameStanding(news.before, believed)) {
      fail(
        `a change from ${describe(news.before)} was told to a session that believes ${describe(believed)}`,
      )
    }
    believed = keeps
    hearing = { ...hearing, told: keeps }
    history.push(`reached the session`)
  }

  /** Every message on its way reaches the session. */
  const deliverAll = () => {
    while (onItsWay.length > 0) deliver()
  }

  const holding = () => down !== 'none'

  /** The watcher sends a batch: the bead as it stands, and each comment's
   * text the journal gives. */
  const batch = () => {
    if (!connected) return
    const texts: Comment[] = []
    if (journal) {
      const roll = random()
      const upTo =
        roll < 0.7
          ? bead.comments
          : roll < 0.85
            ? textedUpTo + Math.floor(random() * (bead.comments - textedUpTo + 1))
            : textedUpTo
      if (roll >= 0.95) textedUpTo = upTo
      for (let number = textedUpTo + 1; number <= upTo; number++) {
        texts.push(commentNumbered(number))
      }
      textedUpTo = Math.max(textedUpTo, upTo)
    }
    const after = standingOf(bead)
    if (believed === undefined) believed = after
    toBelieve ??= after
    if (after.is === 'bead') {
      latestCount = after.comments ?? latestCount
      covered ??= latestCount
    } else {
      for (const number of texts.map(numberOf)) {
        if (number <= latestCount) lateWhereGone.add(number)
      }
    }
    const before = standing
    standing = after
    answered = true
    history.push(`heard ${describe(after)} with ${bead.comments} comments, ${texts.length} texts`)
    const heard = hear(hearing, before, after, texts, holding())
    hearing = heard.hearing
    if (heard.news !== undefined) tell(heard.news)
  }

  /** News held back is released: by the message saying the watcher is back,
   * which keeps the bead as it stands whether or not it tells of it, or
   * because the only message saying it was down was lost. */
  const releaseHeld = (back: boolean) => {
    const released = release(hearing, standing)
    hearing = released.hearing
    if (released.news !== undefined) tell(released.news)
    else if (back) {
      toBelieve = standing
      onItsWay.push({ news: undefined, keeps: standing })
    }
    if (toBelieve?.is !== 'bead') covered = undefined
    down = 'none'
    reachedInOutage = false
  }

  const steps = {
    change: () => {
      if (!bead.exists) return
      bead.status = statuses[Math.floor(random() * statuses.length)] as StatusWord
      history.push(`status ${bead.status}`)
    },
    ready: () => {
      if (!bead.exists) return
      bead.ready = !bead.ready
      history.push(`ready ${bead.ready}`)
    },
    comment: () => {
      if (!bead.exists) return
      bead.comments += 1
      history.push(`comment ${bead.comments}`)
    },
    goOrComeBack: () => {
      bead.exists = !bead.exists
      history.push(bead.exists ? 'back in its tracker' : 'gone from its tracker')
    },
    batch,
    hangUp: () => {
      if (!connected) return
      connected = false
      answered = false
      hearing = connectionDown(hearing)
      history.push('connection down')
    },
    connect: () => {
      if (connected) return
      connected = true
      textedUpTo = bead.comments
      history.push('connected')
    },
    deliver,
    tellDown: () => {
      if (connected || down === 'pending') return
      down = 'pending'
      history.push('down on its way')
    },
    settleDown: () => {
      if (down !== 'pending' || onItsWay.length > 0) return
      if (random() < 0.7) {
        down = 'sent'
        reachedInOutage = true
        history.push('down sent')
        return
      }
      history.push('down lost')
      if (reachedInOutage) down = 'sent'
      else releaseHeld(false)
    },
    tellBack: () => {
      if (down !== 'sent' || !connected || !answered) return
      history.push('back')
      releaseHeld(true)
    },
    restart: () => {
      deliverAll()
      hearing = { told: hearing.told, held: undefined }
      standing = hearing.told
      covered = believed?.is === 'bead' ? believed.comments : undefined
      latestCount = covered ?? 0
      connected = false
      answered = false
      down = 'none'
      reachedInOutage = false
      history.push('server started again')
    },
  }

  /** Once the watcher answers and every message has gone, the session
   * believes the bead as it stands, and has been told of every comment the
   * count shows. */
  const checkSettled = () => {
    steps.connect()
    deliverAll()
    if (down === 'pending') {
      down = 'sent'
      reachedInOutage = true
    }
    batch()
    steps.tellBack()
    batch()
    deliverAll()
    if (!sameStanding(believed, standingOf(bead))) {
      fail(
        `the session believes ${describe(believed)} of a bead that is ${describe(standingOf(bead))}`,
      )
    }
    if (believed?.is === 'bead' && covered !== bead.comments) {
      fail(`the session was told of ${covered} of ${bead.comments} comments`)
    }
  }

  return { steps, checkSettled }
}

test('a session is told each comment once, and each change to its bead, however its news is held back', () => {
  for (let seed = 1; seed <= 2_000; seed++) {
    const random = seeded(seed)
    const session = aSession(seed, random, random() < 0.3)
    const steps = Object.values(session.steps)
    for (let step = 0; step < 80; step++) {
      ;(steps[Math.floor(random() * steps.length)] as () => void)()
    }
    session.checkSettled()
  }
  expect(true).toBe(true)
})

test('a comment told live by a message that reaches the session after its news is held back is not told again', () => {
  const bead = (comments: number): Told => ({
    is: 'bead',
    title: 'the daily wallpaper timer calls dms',
    status: statuses[0] as StatusWord,
    ready: false,
    comments,
  })
  const live = hear(
    { told: bead(0), held: undefined },
    bead(0),
    bead(1),
    [commentNumbered(1)],
    false,
  )
  const heldBack = hear(connectionDown(live.hearing), bead(1), bead(1), [], true)

  const released = release({ ...heldBack.hearing, told: live.news?.now }, bead(1))

  expect(live.news?.comments).toEqual([commentNumbered(1)])
  expect(released.news).toBeUndefined()
})
