import { expect, test } from 'bun:test'
import { Equal } from 'effect'
import {
  answered,
  backNow,
  type Connection,
  connecting,
  dueAt,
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

/** Two watched beads and a session, driven as the plugin drives them: a
 * timer runs at each moment a bead could fall due, a message about an
 * outage goes out whenever one does, and the session is told the watcher is
 * back whenever a bead answers. Every step checks what the session has been
 * told against what the beads have been through. */
const aSession = (seed: number) => {
  const connections = new Map<Bead, Connection>(beads.map((bead) => [bead, connecting]))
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
  const lastOffered = new Map<Bead, { why: Down; reasonSince: number; lost: boolean }>()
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
      connection.reasonSince === last.reasonSince
    )
  }

  const tellDue = () => {
    const told = toTellAt(connections, now, quietFor)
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
      if (onItsWay(bead)) continue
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
      downs.set(bead, connection.why)
      lastOffered.set(bead, {
        why: connection.why,
        reasonSince: connection.reasonSince,
        lost: false,
      })
      connections.set(bead, offered(connection))
    }
    const inOutages = new Map([...downs.keys()].map((bead) => [bead, outages.get(bead) ?? -1]))
    queue.push({ is: 'down', id, downs, outages: inOutages })
    history.push(`message ${id} tells of ${told.join(' and ')}`)
  }

  const tellBack = () => {
    const back = backNow(connections)
    if (back.length === 0) return
    const stillDown = beads.filter((bead) => {
      const told = willBelieve(bead) !== undefined
      return told && connections.get(bead)?.is === 'down'
    })
    if (stillDown.length > 0)
      fail(`the watcher was told back while ${stillDown.join(' and ')} is down`)
    for (const bead of back) {
      if (!believed.has(bead)) fail(`${bead} was told back without being told down`)
      lastOffered.delete(bead)
      connections.set(bead, toldBack(connections.get(bead) as Connection))
    }
    queue.push({ is: 'back', beads: back })
    history.push(`back for ${back.join(' and ')}`)
  }

  /** Let `millis` pass, running each timer that falls due in it. */
  const wait = (millis: number) => {
    const until = now + millis
    for (;;) {
      timers.sort((a, b) => a - b)
      const next = timers[0]
      if (next === undefined || next > until) break
      timers.shift()
      now = Math.max(now, next)
      tellDue()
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

  const goDown = (bead: Bead, why: Down) => {
    const was = connections.get(bead) as Connection
    const goesOn = outageSince(was) !== undefined
    if (!goesOn) outages.set(bead, outagesBegun++)
    if (!goesOn && willBelieve(bead) === undefined) lastOffered.delete(bead)
    const is = wentDown(was, why, now)
    connections.set(bead, is)
    history.push(`${bead} down: ${reasons.indexOf(why)}`)
    if (is === was) return
    const due = dueAt(is, quietFor) ?? now + quietFor
    timers.push(due)
    if (due <= now) wait(0)
  }

  /** The watcher answers on the bead's connection, for the bead or only for
   * its project. */
  const answer = (bead: Bead, aboutTheBead = true) => {
    connections.set(bead, answered(connections.get(bead) as Connection, aboutTheBead))
    history.push(aboutTheBead ? `${bead} answers` : `${bead}'s project answers`)
    tellBack()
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
    const owed = backNow(connections)
    if (owed.length > 0) fail(`the session was not told ${owed.join(' and ')} is back`)
    for (const bead of beads) {
      const connection = connections.get(bead) as Connection
      if (connection.is !== 'down') continue
      const { since, reasonSince, telling, why } = connection
      const told = willBelieve(bead) !== undefined
      const lostInOutage = lostFrom.get(bead) === outages.get(bead)
      if (now >= since + quietFor && !told && !lostInOutage) {
        fail(`${bead} has been down a minute and the session was told nothing`)
      }
      if (now < reasonSince + quietFor || telling === undefined || onItsWay(bead)) continue
      if (!Equal.equals(willBelieve(bead), why) && !lostWithItsReason(bead, why)) {
        fail(`${bead}'s reason has held a minute and the session was not told it`)
      }
    }
  }

  /** Once every bead answers and every message has been sent, the session
   * believes no bead down but one whose message saying it is back was lost. */
  const checkAllBack = () => {
    for (const bead of beads) answer(bead)
    while (queue.length > 0) settle(true)
    for (const bead of believed.keys()) {
      if (!backLost.has(bead)) fail(`the session still believes ${bead} down once it answers`)
    }
  }

  return { goDown, answer, wait, settle, check, checkAllBack }
}

test('the session is told of every outage once it has lasted a minute, and never sooner, though the watcher answers only for a bead’s project', () => {
  for (let seed = 1; seed <= 2_000; seed++) {
    const random = seeded(seed)
    const pick = <T>(from: readonly T[]) => from[Math.floor(random() * from.length)] as T
    const session = aSession(seed)
    for (let step = 0; step < 80; step++) {
      const roll = random()
      if (roll < 0.3) session.goDown(pick(beads), pick(reasons))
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
  const down = wentDown(connecting, why, 0)
  const resumed = wentDown(answered(down, false), why, quietFor / 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor, quietFor)).toEqual([
    'smt-4kd3p.20',
  ])
})

test('an outage a connection ended by answering for the bead starts again where the connection fails', () => {
  const why = reasons[0] as Down
  const down = wentDown(connecting, why, 0)
  const again = wentDown(answered(down, true), why, quietFor / 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', again]]), quietFor, quietFor)).toEqual([])
})

test('an outage whose only message was lost sends none again where it goes on after the watcher answered only for the bead’s project', () => {
  const why = reasons[0] as Down
  const down = wentDown(connecting, why, 0)
  const unsent = lost(offered(down))
  const resumed = wentDown(answered(unsent, false), why, quietFor * 2)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor * 2, quietFor)).toEqual([])
})

test('a lost message from an earlier outage does not put off the first message of one that goes on after the watcher answered only for the bead’s project', () => {
  const [first, second] = reasons as [Down, Down]
  const pending = offered(wentDown(connecting, first, 0))
  const again = wentDown(answered(pending, true), first, quietFor)
  const unsent = lost(answered(again, false))
  const resumed = wentDown(unsent, second, quietFor * 1.5)

  expect(toTellAt(new Map([['smt-4kd3p.20', resumed]]), quietFor * 2, quietFor)).toEqual([
    'smt-4kd3p.20',
  ])
})

test('a lost message from an earlier outage does not hold back the first message of one that began in the same moment', () => {
  const [first, second] = reasons as [Down, Down]
  const carried = answered(wentDown(connecting, first, 0), false)
  const pending = offered(wentDown(carried, second, quietFor * 2))
  const again = wentDown(answered(pending, true), second, quietFor * 2)
  const unsent = lost(again)

  expect(toTellAt(new Map([['smt-4kd3p.20', unsent]]), quietFor * 3, quietFor)).toEqual([
    'smt-4kd3p.20',
  ])
})
