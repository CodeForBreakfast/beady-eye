import { expect, test } from 'bun:test'
import { Equal } from 'effect'
import {
  answered,
  backNow,
  type Connection,
  connecting,
  dueAt,
  latestReason,
  lost,
  offered,
  sent,
  toldBack,
  toTellAt,
  wentDown,
} from './outage'
import { seeded } from './seeded'
import { ConfigUnreadable, type Down, SocketDown } from './watcher'

const quietFor = 60_000

const reasons: readonly Down[] = [
  new SocketDown({ at: '/tmp/harbour/watch.sock', why: 'refused' }),
  new SocketDown({ at: '/tmp/harbour/watch.sock', why: 'closed' }),
  new SocketDown({ at: '/tmp/harbour/watch.sock', why: 'wedged' }),
  new SocketDown({ at: '/tmp/harbour/watch.sock', why: 'protocol' }),
  new SocketDown({ at: '/tmp/summit/watch.sock', why: 'refused' }),
  new ConfigUnreadable({ config: '/tmp/harbour/bdi.toml', reason: 'it is not TOML' }),
  'nowhere',
]

/** Two reasons, so that the property often sees one return after another. */
const returning = reasons.slice(0, 2)

const beads = ['smt-4kd3p.20', 'hbr-2m7.4'] as const
type Bead = (typeof beads)[number]

type Message =
  | {
      readonly is: 'down'
      readonly id: number
      readonly downs: ReadonlyMap<Bead, Down>
      /** The outage each bead it tells of is in. */
      readonly outages: ReadonlyMap<Bead, number>
    }
  | { readonly is: 'back'; readonly beads: readonly Bead[] }

/** What a bead's watch hears from the one connection to the watcher. */
type Heard =
  | { readonly is: 'down'; readonly why: Down; readonly at: number; readonly failure: number }
  | { readonly is: 'answer'; readonly aboutTheBead: boolean }

/** Two watched beads and a session, driven as the plugin drives them: the
 * one connection fails for both, each bead hears what the connection says
 * in its own turn, a timer runs at each moment a bead could fall due, a
 * message about an outage goes out whenever one does, and the session is
 * told the watcher is back whenever a bead answers. Every step checks what
 * the session has been told against what the beads have been through. */
const aSession = (seed: number, random: () => number) => {
  const connections = new Map<Bead, Connection>(beads.map((bead) => [bead, connecting]))
  /** What each bead has yet to hear, and when it hears it, in order. */
  const pending = new Map<Bead, { heard: Heard; at: number }[]>(beads.map((bead) => [bead, []]))
  /** How many times the connection has gone down, and the latest of those
   * failures each bead has heard. */
  let failures = 0
  const heardFailure = new Map<Bead, number>()
  /** When each bead, down past its minute with the session told nothing,
   * was first seen so while it had yet to hear all the connection said. */
  const owedWhileBehind = new Map<Bead, number>()
  const believed = new Map<Bead, Down>()
  /** The outage each bead is in or last was, numbered in the order they
   * began, since several can begin and end in one moment. */
  const outages = new Map<Bead, number>()
  let outagesBegun = 0
  /** The outage of the message saying each bead is down that was last lost,
   * so that only a message from the outage it is in excuses its silence. */
  const lostFrom = new Map<Bead, number>()
  /** Beads whose message saying the watcher is back could not be sent, so
   * the session goes on believing them down. */
  const backLost = new Set<Bead>()
  /** The reason in the latest message saying each bead is down, when the
   * bead went down for it, and whether it was lost, until the session is told
   * the bead is back. */
  const lastOffered = new Map<Bead, { why: Down; reasonFrom: number; lost: boolean }>()
  /** Each bead's reason in the outage it is in or carries, and the number
   * of the failure that began it, since several failures can fall in one
   * moment. */
  const reasonOf = new Map<Bead, { why: Down; from: number }>()
  const queue: Message[] = []
  const history: string[] = []
  const timers: number[] = []
  let now = 0
  let nextId = 0

  const fail = (what: string) => {
    throw new Error(`seed ${seed}: ${what}, at ${now} ms, after: ${history.join('; ')}`)
  }

  /** Why the session will believe `bead` is down once every message on its
   * way has reached it, where it will, taking a message saying the bead is
   * back as reaching it, since the plugin cannot tell it did not. */
  const willBelieve = (bead: Bead) => {
    let why = backLost.has(bead) ? undefined : believed.get(bead)
    for (const message of queue) {
      if (message.is === 'down') why = message.downs.get(bead) ?? why
      else if (message.beads.includes(bead)) why = undefined
    }
    return why
  }

  /** Whether a message telling of the bead in this outage is on its way, so
   * that it is told of again only once that message has reached the session
   * or been lost. */
  const onItsWay = (bead: Bead) => {
    let down = false
    for (const message of queue) {
      if (message.is === 'down') down ||= message.downs.has(bead)
      else if (message.beads.includes(bead)) down = false
    }
    return down
  }

  /** Whether the bead is still down for the reason a lost message gave, and
   * has been since that message. */
  const lostWithItsReason = (bead: Bead, why: Down) => {
    const last = lastOffered.get(bead)
    const connection = connections.get(bead) as Connection
    return (
      last?.lost === true &&
      Equal.equals(last.why, why) &&
      connection.is === 'down' &&
      reasonOf.get(bead)?.from === last.reasonFrom
    )
  }

  const isBehind = (bead: Bead) => (pending.get(bead)?.length ?? 0) > 0

  const tellDue = () => {
    const told = toTellAt(connections, now, quietFor, failures)
    if (told.length === 0) return
    /** Whether the bead was told of in this outage and its reason has since
     * changed, and not held a minute. */
    const settling = (bead: Bead) => {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down' || !lastOffered.has(bead)) return false
      const { why, reasonSince } = connection
      return !lostWithItsReason(bead, why) && now - reasonSince < quietFor
    }
    const due = beads.some((bead) => {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down' || onItsWay(bead)) return false
      const { why, since, reasonSince } = connection
      if (Equal.equals(willBelieve(bead), why) || lostWithItsReason(bead, why)) return false
      return now - (lastOffered.has(bead) ? reasonSince : since) >= quietFor
    })
    if (!due) fail('a message went out with no bead down a minute for a reason it could tell')
    for (const bead of beads) {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down') continue
      if (told.includes(bead) && onItsWay(bead)) {
        fail(`${bead} was told of while a message telling of it is on its way`)
      }
      if (onItsWay(bead) || isBehind(bead)) continue
      const knows = Equal.equals(willBelieve(bead), connection.why)
      if (told.includes(bead) && !knows && settling(bead)) {
        fail(`${bead} was told of a reason that has not held a minute`)
      }
      if (!told.includes(bead) && !knows && !settling(bead)) {
        fail(`${bead} was left out of a message while the session does not know why it is down`)
      }
    }
    const id = nextId++
    const downs = new Map<Bead, Down>()
    for (const bead of told) {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down') return fail(`${bead} was told of while not down`)
      if (heardFailure.get(bead) !== failures) {
        fail(`${bead} was told of before it heard the connection's latest failure`)
      }
      downs.set(bead, connection.why)
      lastOffered.set(bead, {
        why: connection.why,
        reasonFrom: reasonOf.get(bead)?.from ?? -1,
        lost: false,
      })
      connections.set(bead, offered(connection))
    }
    const inOutages = new Map([...downs.keys()].map((bead) => [bead, outages.get(bead) ?? -1]))
    queue.push({ is: 'down', id, downs, outages: inOutages })
    history.push(`message ${id} tells of ${told.join(' and ')}`)
  }

  /** The number of the connection's latest failure, where it has failed. */
  const latestFailure = () => (failures === 0 ? undefined : failures)

  const tellBack = () => {
    const back = backNow(connections, latestFailure())
    if (back.length === 0) return
    const stillDown = beads.filter((bead) => {
      const told = willBelieve(bead) !== undefined
      return told && connections.get(bead)?.is === 'down'
    })
    if (stillDown.length > 0)
      fail(`the watcher was told back while ${stillDown.join(' and ')} is down`)
    for (const bead of back) {
      if (!believed.has(bead)) fail(`${bead} was told back without being told down`)
      if (heardFailure.get(bead) !== failures) {
        fail(`${bead} was told back before it heard the connection's latest failure`)
      }
      lastOffered.delete(bead)
      connections.set(bead, toldBack(connections.get(bead) as Connection))
    }
    queue.push({ is: 'back', beads: back })
    history.push(`back for ${back.join(' and ')}`)
  }

  /** The bead whose turn to hear comes first, and when. */
  const nextHeard = () =>
    beads.reduce<{ bead: Bead; at: number } | undefined>((first, bead) => {
      const at = pending.get(bead)?.[0]?.at
      return at === undefined || (first !== undefined && first.at <= at) ? first : { bead, at }
    }, undefined)

  /** Let `millis` pass, running each timer that falls due in it and letting
   * each bead hear what it is due to, in an order the seed picks where they
   * fall in one moment. */
  const wait = (millis: number) => {
    const until = now + millis
    for (;;) {
      timers.sort((a, b) => a - b)
      const timer = timers[0]
      const heard = nextHeard()
      const timerFirst =
        timer !== undefined &&
        (heard === undefined || timer < heard.at || (timer === heard.at && random() < 0.5))
      if (timerFirst) {
        if (timer > until) break
        timers.shift()
        now = Math.max(now, timer)
        tellDue()
        continue
      }
      if (heard === undefined || heard.at > until) break
      now = Math.max(now, heard.at)
      const queued = pending.get(heard.bead) as { heard: Heard; at: number }[]
      take(heard.bead, (queued.shift() as { heard: Heard }).heard)
    }
    now = until
    history.push(`waited to ${now}`)
  }

  /** When the outage the bead is in or carries began, where it is in one. */
  const outageSince = (connection: Connection) =>
    connection.is === 'down'
      ? connection.since
      : connection.is === 'answering'
        ? connection.ending?.since
        : undefined

  /** The bead hears the connection go down at `at`, or the watcher answer. */
  const take = (bead: Bead, heard: Heard) => {
    const was = connections.get(bead) as Connection
    if (heard.is === 'answer') {
      connections.set(bead, answered(was, heard.aboutTheBead))
      history.push(heard.aboutTheBead ? `${bead} answers` : `${bead}'s project answers`)
      tellBack()
      return
    }
    const { why, at, failure } = heard
    heardFailure.set(bead, failure)
    const goesOn = outageSince(was) !== undefined
    if (!goesOn) outages.set(bead, outagesBegun++)
    if (!goesOn && willBelieve(bead) === undefined) lastOffered.delete(bead)
    const reason = reasonOf.get(bead)
    if (!goesOn || reason === undefined || !Equal.equals(reason.why, why)) {
      reasonOf.set(bead, { why, from: failure })
    }
    const is = wentDown(was, why, at, failure)
    connections.set(bead, is)
    history.push(`${bead} hears down: ${reasons.indexOf(why)} from ${at}`)
    if (is === was) return
    timers.push(dueAt(is, quietFor) ?? at + quietFor)
  }

  /** Queue `heard` for `bead` to hear after `lag`, and after all it has yet to
   * hear. */
  const toHear = (bead: Bead, heard: Heard, lag: number) => {
    const queued = pending.get(bead) as { heard: Heard; at: number }[]
    queued.push({ heard, at: Math.max(now + lag, queued.at(-1)?.at ?? now) })
  }

  /** The connection goes down `why`, and each bead hears it within half a
   * minute. */
  const goDown = (why: Down) => {
    failures += 1
    history.push(`down ${failures}: ${reasons.indexOf(why)}`)
    for (const bead of beads) {
      const lag = random() < 0.5 ? 0 : Math.floor((random() * quietFor) / 2)
      toHear(bead, { is: 'down', why, at: now, failure: failures }, lag)
    }
    wait(0)
  }

  /** The watcher answers on the bead's connection, for the bead or only for
   * its project. */
  const answer = (bead: Bead, aboutTheBead = true) => {
    toHear(bead, { is: 'answer', aboutTheBead }, 0)
    wait(0)
  }

  /** Send the session the oldest message on its way, or lose it. */
  const settle = (reaches: boolean) => {
    const message = queue.shift()
    if (message === undefined) return
    history.push(
      `${message.is === 'down' ? `message ${message.id}` : 'back'} ${reaches ? 'sent' : 'lost'}`,
    )
    if (message.is === 'back') {
      for (const bead of message.beads) {
        if (reaches) believed.delete(bead)
        else backLost.add(bead)
      }
      return
    }
    for (const [bead, why] of message.downs) {
      const connection = connections.get(bead) as Connection
      if (!reaches) {
        const outage = message.outages.get(bead) ?? -1
        lostFrom.set(bead, outage)
        const last = lastOffered.get(bead)
        if (last !== undefined && Equal.equals(last.why, why)) last.lost = true
        const fromAnEarlierOutage =
          outageSince(connection) !== undefined && outage !== outages.get(bead)
        if (fromAnEarlierOutage && willBelieve(bead) === undefined) lastOffered.delete(bead)
        connections.set(bead, lost(connection))
        continue
      }
      const before = believed.get(bead)
      const missed = backLost.has(bead)
      if (before !== undefined && Equal.equals(before, why) && !missed) {
        fail(`${bead} was told twice running that it is down for the same reason`)
      }
      believed.set(bead, why)
      backLost.delete(bead)
      connections.set(bead, sent(connection))
    }
    tellDue()
    tellBack()
  }

  /** What must hold of each bead whatever has happened. */
  const check = () => {
    const owed = backNow(connections, latestFailure())
    if (owed.length > 0) fail(`the session was not told ${owed.join(' and ')} is back`)
    for (const bead of beads) {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down') {
        owedWhileBehind.delete(bead)
        continue
      }
      const { since, reasonSince, telling, why } = connection
      const told = willBelieve(bead) !== undefined
      const lostInOutage = lostFrom.get(bead) === outages.get(bead)
      const untold = now >= since + quietFor && !told && !lostInOutage
      if (!untold) owedWhileBehind.delete(bead)
      if (untold && !isBehind(bead)) {
        fail(`${bead} has been down a minute and the session was told nothing`)
      }
      if (untold && isBehind(bead)) {
        const from = owedWhileBehind.get(bead) ?? now
        owedWhileBehind.set(bead, from)
        if (now >= from + quietFor) {
          fail(`${bead} has been down past its minute and was told nothing in one more`)
        }
      }
      if (isBehind(bead)) continue
      if (now < reasonSince + quietFor || telling === undefined || onItsWay(bead)) continue
      if (!Equal.equals(willBelieve(bead), why) && !lostWithItsReason(bead, why)) {
        fail(`${bead}'s reason has held a minute and the session was not told it`)
      }
    }
  }

  /** Once every bead answers and every message has been sent, the session
   * believes no bead down but one whose message saying it is back was lost. */
  const checkAllBack = () => {
    for (const bead of beads) toHear(bead, { is: 'answer', aboutTheBead: true }, 0)
    wait(quietFor)
    while (queue.length > 0) settle(true)
    for (const bead of believed.keys()) {
      if (!backLost.has(bead)) fail(`the session still believes ${bead} down once it answers`)
    }
  }

  return { goDown, answer, wait, settle, check, checkAllBack }
}

test('the session is told of every outage once it has lasted a minute, and never sooner, though the watcher answers only for a bead’s project and a bead hears the connection late', () => {
  for (let seed = 1; seed <= 2_000; seed++) {
    const random = seeded(seed)
    const pick = <T>(from: readonly T[]) => from[Math.floor(random() * from.length)] as T
    const session = aSession(seed, random)
    for (let step = 0; step < 80; step++) {
      const roll = random()
      if (roll < 0.3) session.goDown(pick(returning))
      else if (roll < 0.4) session.answer(pick(beads))
      else if (roll < 0.45) session.answer(pick(beads), false)
      else if (roll < 0.75) session.wait(Math.floor(random() * quietFor * 1.5))
      else session.settle(random() < 0.8)
      session.check()
    }
    session.checkAllBack()
  }
  expect(true).toBe(true)
})

test('an outage a connection ended by answering only for the bead’s project goes on from its start where the connection fails before answering for the bead', () => {
  const why = reasons[0] as Down
  const down = wentDown(connecting, why, 0, 1)
  const resumed = wentDown(answered(down, false), why, quietFor / 2, 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor, quietFor, 2)).toEqual([
    'smt-4kd3p.20',
  ])
})

test('an outage a connection ended by answering for the bead starts again where the connection fails', () => {
  const why = reasons[0] as Down
  const down = wentDown(connecting, why, 0, 1)
  const again = wentDown(answered(down, true), why, quietFor / 2, 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', again]]), quietFor, quietFor, 2)).toEqual([])
})

test('an outage whose only message was lost sends none again where it goes on after the watcher answered only for the bead’s project', () => {
  const why = reasons[0] as Down
  const down = wentDown(connecting, why, 0, 1)
  const unsent = lost(offered(down))
  const resumed = wentDown(answered(unsent, false), why, quietFor * 2, 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor * 2, quietFor, 2)).toEqual([])
})

test('a lost message from an earlier outage does not put off the first message of one that goes on after the watcher answered only for the bead’s project', () => {
  const [first, second] = reasons as [Down, Down]
  const pending = offered(wentDown(connecting, first, 0, 1))
  const again = wentDown(answered(pending, true), first, quietFor, 2)
  const unsent = lost(answered(again, false))
  const resumed = wentDown(unsent, second, quietFor * 1.5, 3)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor * 2, quietFor, 3)).toEqual([
    'smt-4kd3p.20',
  ])
})

test('a watch that has yet to hear a newer failure is told of it once it does, and never of the reason it held before', () => {
  const [older, newer] = reasons as [Down, Down]
  const leads = wentDown(wentDown(connecting, older, 0, 1), newer, quietFor / 2, 2)
  const lags = wentDown(connecting, older, 0, 1)
  const both = (lead: Connection, lag: Connection) =>
    new Map([
      ['smt-4kd3p.20', lead],
      ['hbr-2m7.4', lag],
    ])

  const first = both(leads, lags)
  expect(toTellAt(first, quietFor, quietFor, 2)).toEqual(['smt-4kd3p.20'])

  const leadTold = sent(offered(leads))
  const caughtUp = wentDown(lags, newer, quietFor / 2, 2)
  expect(toTellAt(both(leadTold, caughtUp), quietFor + 1, quietFor, 2)).toEqual(['hbr-2m7.4'])

  const lagTold = sent(offered(caughtUp))
  expect(toTellAt(both(leadTold, lagTold), quietFor * 3, quietFor, 2)).toEqual([])
})

test('a watch yet to hear a reason come and go and return is told of it only once it has held a minute since it returned', () => {
  const [returning, between, before] = reasons as [Down, Down, Down]
  const told = sent(offered(wentDown(connecting, before, -quietFor * 2, 1)))
  const lags = wentDown(told, returning, 0, 2)
  const leads = wentDown(wentDown(lags, between, quietFor * 0.66, 3), returning, quietFor * 0.91, 4)
  const both = (lag: Connection) =>
    new Map([
      ['smt-4kd3p.20', leads],
      ['hbr-2m7.4', lag],
    ])

  expect(toTellAt(both(lags), quietFor, quietFor, 4)).toEqual([])

  const caughtUp = wentDown(
    wentDown(lags, between, quietFor * 0.66, 3),
    returning,
    quietFor * 0.91,
    4,
  )
  expect(toTellAt(both(caughtUp), quietFor * 1.9, quietFor, 4)).toEqual([])
  expect(toTellAt(both(caughtUp), quietFor * 1.91, quietFor, 4)).toEqual([
    'smt-4kd3p.20',
    'hbr-2m7.4',
  ])
})

test('a lost message from an earlier outage does not hold back the first message of one that began in the same moment', () => {
  const [first, second] = reasons as [Down, Down]
  const carried = answered(wentDown(connecting, first, 0, 1), false)
  const pending = offered(wentDown(carried, second, quietFor * 2, 2))
  const again = wentDown(answered(pending, true), second, quietFor * 2, 3)
  const unsent = lost(again)

  expect(toTellAt(new Map([['smt-4kd3p.20', unsent]]), quietFor * 3, quietFor, 3)).toEqual([
    'smt-4kd3p.20',
  ])
})

test('a reason that clears and returns in the moment a message gave it falls due a minute on once that message is lost', () => {
  const [returning, between] = reasons as [Down, Down]
  const pending = offered(wentDown(connecting, returning, 0, 1))
  const unsent = lost(wentDown(wentDown(pending, between, 0, 2), returning, 0, 3))

  expect(dueAt(unsent, quietFor)).toBe(quietFor)
})

test('the reason the watcher is down is the one a bead heard last, though a bead yet to hear it went down in the same moment', () => {
  const [older, newer] = reasons as [Down, Down]
  const lags = wentDown(connecting, older, 0, 1)
  const leads = wentDown(lags, newer, 0, 2)

  expect(latestReason([lags, leads])).toBe(newer)
  expect(latestReason([leads, lags])).toBe(newer)
})
