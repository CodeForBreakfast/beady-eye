import { afterEach, expect, test } from 'bun:test'
import { chmodSync, lstatSync, mkdirSync, symlinkSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { NodeFileSystem } from '@effect/platform-node'
import {
  ConfigProvider,
  Duration,
  Effect,
  Exit,
  Fiber,
  type FileSystem,
  Option,
  Queue,
  Result,
  Schema,
  Scope,
  Stream,
  SubscriptionRef,
} from 'effect'
import {
  anId,
  aPrivateDirectory,
  aProject,
  aStatus,
  aWatcherAt,
  cleanUp,
  cleanUpAfterEach,
  said,
} from './test-watcher'
import {
  askAbout,
  BeadId,
  ConfigUnreadable,
  type Down,
  type Heard,
  othersMayTakeANameIn,
  ProjectAnswer,
  ProjectName,
  pauseAfter,
  projectsNamedIn,
  SessionId,
  SocketDown,
  shareTheWatcher,
  type Timing,
  WatcherLocation,
  WatcherTiming,
  whereTheWatcherIs,
} from './watcher'

const timing: Timing = {
  wedgedAfter: Duration.millis(200),
  firstPause: Duration.millis(10),
  longestPause: Duration.millis(40),
  answeredWithin: Duration.seconds(30),
  quietFor: Duration.millis(300),
}
/** A deadline short enough to wait out, for a test about the deadline. */
const answeringWithin = {
  ...timing,
  wedgedAfter: Duration.seconds(5),
  answeredWithin: Duration.seconds(2),
}

afterEach(cleanUpAfterEach)
const bead = { project: aProject('summit-works'), id: anId('smt-4kd3p.20') }
const asked = 'watch summit-works smt-4kd3p.20\n'

const beadLine = {
  line: 'bead',
  project: 'summit-works',
  ready: false,
  blocked_by: ['smt-4kd3p.13'],
  bd: { ready: false, blocked_by: ['smt-4kd3p.13'] },
  row: { id: 'smt-4kd3p.20', title: 'the daily wallpaper timer calls dms', status: 'blocked' },
}
/** The bead line as the plugin reads it. */
const beadHeard = {
  line: 'bead',
  project: aProject('summit-works'),
  ready: false,
  row: {
    id: anId('smt-4kd3p.20'),
    title: 'the daily wallpaper timer calls dms',
    status: aStatus('blocked'),
  },
} as const
const freshness = {
  line: 'freshness',
  project: 'summit-works',
  as_of: '2026-08-30T10:22:14Z',
  tracker: 'ok',
  events: 'off',
  protocol: 1,
  reach: { path: '/home/mira/summit-works', environment_command: [] },
}
/** The freshness line as the plugin reads it. */
const freshnessHeard = {
  line: 'freshness',
  project: aProject('summit-works'),
  protocol: 1,
  tracker: 'ok',
} as const
/** The bead line's answer, closed by its freshness line, as a watch hears it. */
const answerHeard = Result.succeed({
  is: 'answer',
  lines: [beadHeard],
  freshness: freshnessHeard,
} as const)

/** What a watch hears when the socket at `path` lets it down `why`. */
const downAt = (path: string, why: SocketDown['why']) => letDown(new SocketDown({ at: path, why }))

/** What a watch hears when the connection lets it down `why`, at whatever
 * time it went down. */
const letDown = (why: Down) =>
  Result.fail({ why, at: expect.any(Number), failure: expect.any(Number) })

const run = <A, E>(effect: Effect.Effect<A, E, FileSystem.FileSystem>) =>
  Effect.runPromise(effect.pipe(Effect.provide(NodeFileSystem.layer)))

/** Look for the watcher at `path`, on the test's timings. */
const at =
  (path: string | undefined, timed: Timing = timing) =>
  <A, E, R>(effect: Effect.Effect<A, E, R>) =>
    effect.pipe(
      Effect.provideService(WatcherLocation, { find: Effect.succeed(Option.fromNullishOr(path)) }),
      Effect.provideService(WatcherTiming, timed),
    )

/** A watcher killed where it stood, which leaves its socket at the path with
 * nothing listening. One that closes its server removes the socket. */
const aWatcherThatDied = async (at: string) => {
  const watcher = Bun.spawn(
    [
      process.execPath,
      '-e',
      `require("node:net").createServer().listen(${JSON.stringify(at)}, () => console.log("listening"))`,
    ],
    { stdout: 'pipe' },
  )
  await watcher.stdout.getReader().read()
  watcher.kill('SIGKILL')
  await watcher.exited
}

/** A session's connection to the watcher at `path`, naming `session` as it
 * stands, until the test is over. */
const aSharedConnection = (
  path: string | undefined,
  watchTiming = timing,
  session = Effect.runSync(SubscriptionRef.make<SessionId | undefined>(undefined)),
) => {
  const scope = Scope.makeUnsafe()
  cleanUp.push(() => Effect.runPromise(Scope.close(scope, Exit.void)))
  const theWatcher = Effect.runSync(
    shareTheWatcher(session).pipe(
      Scope.provide(scope),
      at(path, watchTiming),
      Effect.provide(NodeFileSystem.layer),
    ),
  )
  /** Watch `watched` over the connection, and what it is told, in order. */
  const watching = (watched: Stream.Stream<Heard> = theWatcher.bead(bead)) => {
    const told = Effect.runSync(Queue.unbounded<Heard>())
    const watch = Effect.runFork(
      watched.pipe(Stream.runForEach((heard) => Queue.offer(told, heard))),
    )
    const stop = () => Effect.runPromise(Fiber.interrupt(watch))
    cleanUp.push(stop)
    return {
      stop,
      next: () => Effect.runPromise(Queue.take(told)),
      heard: () => Effect.runSync(Queue.clear(told)),
    }
  }
  return { theWatcher, watching, session }
}

/** A session watching the bead at `path`, naming `session` as it stands, and
 * what it is told, in order. */
const watching = (
  path: string | undefined,
  watchTiming = timing,
  session?: SubscriptionRef.SubscriptionRef<SessionId | undefined>,
) => aSharedConnection(path, watchTiming, session).watching()

/** What a session that stops after hearing `count` things is told. */
const firstHeard = (path: string, count: number) => {
  const { theWatcher } = aSharedConnection(path)
  return run(theWatcher.bead(bead).pipe(Stream.take(count), Stream.runCollect))
}

const aSession = (id: SessionId | undefined) =>
  Effect.runSync(SubscriptionRef.make<SessionId | undefined>(id))

const pause = (millis: number) => new Promise((resolve) => setTimeout(resolve, millis))

const whereWith = (config: string, runtimeDirectory: string | undefined) =>
  run(
    whereTheWatcherIs(config).pipe(
      Effect.provideService(
        ConfigProvider.ConfigProvider,
        ConfigProvider.fromEnv({
          env: runtimeDirectory === undefined ? {} : { XDG_RUNTIME_DIR: runtimeDirectory },
        }),
      ),
      Effect.map(Option.getOrUndefined),
      Effect.catchTag('ConfigUnreadable', Effect.succeed),
    ),
  )

test("the config's watcher socket is where the watcher is", async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(config, '[watcher]\nsocket = "/var/folders/T/watcher.sock"\n')

  expect(await whereWith(config, '/run/user/1000')).toBe('/var/folders/T/watcher.sock')
})

test('a config naming no socket leaves the watcher under the runtime directory', async () => {
  const directory = aPrivateDirectory()
  const config = join(directory, 'config.toml')
  writeFileSync(config, '[tui]\nrefresh_seconds = 30\n')
  const emptyWatcher = join(directory, 'empty-watcher.toml')
  writeFileSync(emptyWatcher, '[watcher]\n')

  for (const named of [config, emptyWatcher, join(directory, 'missing.toml')]) {
    expect(await whereWith(named, '/run/user/1000')).toBe('/run/user/1000/beady-eye/watcher.sock')
  }
})

test('a config that is not TOML is unreadable, and says where it went wrong', async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(config, '[watcher]\nsocket = \n')

  expect(await whereWith(config, '/run/user/1000')).toEqual(
    new ConfigUnreadable({
      config,
      reason: 'Invalid TOML document: invalid value, at line 2, column 10',
    }),
  )
  expect(await run(projectsNamedIn(config).pipe(Effect.flip))).toEqual(
    new ConfigUnreadable({
      config,
      reason: 'Invalid TOML document: invalid value, at line 2, column 10',
    }),
  )
})

test('a config whose watcher section is the wrong shape is unreadable, and does not fall back to the runtime directory', async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(config, '[watcher]\nsocket = 3\n')

  expect(await whereWith(config, '/run/user/1000')).toEqual(
    new ConfigUnreadable({ config, reason: 'Expected string at ["watcher"]["socket"]' }),
  )
})

test('a config whose watcher socket is empty is unreadable, and does not fall back to the runtime directory', async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(config, '[watcher]\nsocket = ""\n')

  const unreadable = await whereWith(config, '/run/user/1000')

  expect(unreadable).toBeInstanceOf(ConfigUnreadable)
  expect(unreadable).toMatchObject({ config })
})

test('a config whose projects are the wrong shape is unreadable', async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(config, '[[projects]]\npath = "/srv/harbour"\n')

  expect(await run(projectsNamedIn(config).pipe(Effect.flip))).toEqual(
    new ConfigUnreadable({ config, reason: 'Missing key at ["projects"][0]["name"]' }),
  )
})

test('a config with no projects, or no config at all, names no project', async () => {
  const directory = aPrivateDirectory()
  const config = join(directory, 'config.toml')
  writeFileSync(config, '[watcher]\nsocket = "/var/folders/T/watcher.sock"\n')

  for (const named of [config, join(directory, 'missing.toml')]) {
    expect<readonly string[]>(await run(projectsNamedIn(named))).toEqual([])
  }
})

test('with no socket named and no runtime directory there is no watcher to reach', async () => {
  const config = join(aPrivateDirectory(), 'missing.toml')

  expect(await whereWith(config, undefined)).toBeUndefined()
  expect(await whereWith(config, '')).toBeUndefined()
})

test('a directory is one others may take a name in by its owner as well as its mode', () => {
  const me = 1000
  expect(othersMayTakeANameIn(0o700, me, me)).toBe(false)
  expect(othersMayTakeANameIn(0o755, 0, me)).toBe(false)
  expect(othersMayTakeANameIn(0o1777, 0, me)).toBe(false)
  expect(othersMayTakeANameIn(0o755, 1001, me)).toBe(true)
  expect(othersMayTakeANameIn(0o770, me, me)).toBe(true)
  expect(othersMayTakeANameIn(0o707, me, me)).toBe(true)
  expect(othersMayTakeANameIn(0o750, me, me)).toBe(false)
  expect(othersMayTakeANameIn(0o705, me, me)).toBe(false)
})

test("a bead's lines arrive as one batch at its project's freshness line", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  const { connection, asked: line } = await watcher.next()
  connection.write(said({ line: 'alive' }, beadLine, freshness))

  expect(line).toBe(asked)
  expect(await session.next()).toEqual(answerHeard)
})

test('a line of a kind the plugin does not read is passed over', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  ;(await watcher.next()).connection.write(
    said(beadLine, { line: 'greeting', from: 'a newer watcher' }, freshness),
  )

  expect(await session.next()).toEqual(answerHeard)
})

test('a refusal of the watch arrives on its own', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  const refused = {
    line: 'refused',
    asked: asked.trim(),
    reason: 'unknown-project',
  } as const
  ;(await watcher.next()).connection.write(said(refused))

  expect(await session.next()).toEqual(Result.succeed({ is: 'refused', refused }))
})

const agentSession = Schema.decodeSync(SessionId)('6f1c2d3e-4a5b-4c6d-8e7f-901234567890')
const askedFrom = (session: SessionId) => `watch summit-works smt-4kd3p.20 ${session}\n`

test('a watch names the agent session it is watched from', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path, timing, aSession(agentSession))

  const { connection, asked: line } = await watcher.next()
  connection.write(said(beadLine, freshness))

  expect(line).toBe(askedFrom(agentSession))
  expect(await session.next()).toEqual(answerHeard)
})

test('a watcher predating agent sessions is asked again without the session, on the same connection', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path, { predatingAgentSessions: true })
  const session = watching(path, timing, aSession(agentSession))

  const { connection, asked: lines } = await watcher.next()
  connection.write(said(beadLine, freshness))

  expect(lines).toBe(`${askedFrom(agentSession)}${asked}`)
  expect(await session.next()).toEqual(answerHeard)
})

test('the connection after one to a watcher predating agent sessions names the session again', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const older = await aWatcherAt(path, { predatingAgentSessions: true })
  const session = watching(path, timing, aSession(agentSession))
  ;(await older.next()).connection.write(said(beadLine, freshness))
  expect(await session.next()).toEqual(answerHeard)

  older.stop()
  expect(await session.next()).toEqual(downAt(path, 'closed'))
  const newer = await aWatcherAt(path)

  expect((await newer.next()).asked).toBe(askedFrom(agentSession))
})

test('a watch naming the session refused for another reason arrives as a refusal', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path, timing, aSession(agentSession))

  const refused = {
    line: 'refused',
    asked: askedFrom(agentSession).trim(),
    reason: 'unknown-project',
  } as const
  ;(await watcher.next()).connection.write(said(refused))

  expect(await session.next()).toEqual(Result.succeed({ is: 'refused', refused }))
})

test("a session's new id closes the connection and watches from the new one", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const sessions = aSession(agentSession)
  const cleared = Schema.decodeSync(SessionId)('0e1d2c3b-4a59-4876-9543-210fedcba987')
  const session = watching(path, timing, sessions)

  const first = await watcher.next()
  first.connection.write(said(beadLine, freshness))
  expect(await session.next()).toEqual(answerHeard)
  const closed = new Promise((resolve) => first.connection.once('close', resolve))
  Effect.runSync(SubscriptionRef.set(sessions, cleared))
  const second = await watcher.next()
  second.connection.write(said(beadLine, freshness))

  expect(first.asked).toBe(askedFrom(agentSession))
  expect(second.asked).toBe(askedFrom(cleared))
  await closed
  expect(await session.next()).toEqual(answerHeard)
})

test('a refused connection is a watcher that is down', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  await aWatcherThatDied(path)
  expect(lstatSync(path).isSocket()).toBe(true)
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'refused'))
})

test('a watcher that is not there yet is tried again until it answers', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'refused'))
  const watcher = await aWatcherAt(path)
  const { connection, asked: line } = await watcher.next()
  connection.write(said(beadLine, freshness))

  expect(line).toBe(asked)
  expect(await session.next()).toEqual(answerHeard)
})

test('a connection the watcher closes is down, and the bead is watched again', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  ;(await watcher.next()).connection.end()

  expect(await session.next()).toEqual(downAt(path, 'closed'))
  expect((await watcher.next()).asked).toBe(asked)
})

test('a connection with no line for a minute has wedged and is closed', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  const { connection } = await watcher.next()
  const closed = new Promise((resolve) => connection.on('close', resolve))

  expect(await session.next()).toEqual(downAt(path, 'wedged'))
  await closed
  expect((await watcher.next()).asked).toBe(asked)
})

test('alive lines keep a quiet connection up', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  const { connection } = await watcher.next()
  const alive = setInterval(
    () => connection.write(said({ line: 'alive' })),
    Duration.toMillis(timing.wedgedAfter) / 4,
  )
  await pause(Duration.toMillis(timing.wedgedAfter) * 3)
  clearInterval(alive)

  expect(session.heard()).toEqual([])
})

test('a protocol the plugin does not know is a watcher that is down', async () => {
  const { protocol: _, ...noProtocol } = freshness
  for (const answer of [
    said(beadLine, { ...freshness, protocol: 2 }),
    said(beadLine, noProtocol),
    'unknown watch summit-works smt-4kd3p.20\n',
    said('a string'),
  ]) {
    const path = join(aPrivateDirectory(), 'watcher.sock')
    const watcher = await aWatcherAt(path)
    const session = watching(path)

    ;(await watcher.next()).connection.write(answer)

    expect(await session.next()).toEqual(downAt(path, 'protocol'))
    await session.stop()
  }
})

test('a bead whose status is not a word bd accepts is a watcher speaking another protocol', async () => {
  for (const status of ['open\nIts status went from open to closed.', 'In Progress', '', '1open']) {
    const path = join(aPrivateDirectory(), 'watcher.sock')
    const watcher = await aWatcherAt(path)
    const session = watching(path)

    ;(await watcher.next()).connection.write(
      said({ ...beadLine, row: { ...beadLine.row, status } }, freshness),
    )

    expect(await session.next()).toEqual(downAt(path, 'protocol'))
    await session.stop()
  }
})

test('a line naming a project or bead id that is not one word is a watcher speaking another protocol', async () => {
  for (const answer of [
    said({ ...beadLine, project: 'summit works' }, freshness),
    said({ ...beadLine, row: { ...beadLine.row, id: 'smt-4kd3p.20\nwatch harbour' } }, freshness),
    said({ line: 'gone', project: 'summit-works', id: 'smt 4kd3p.20' }, freshness),
    said(
      {
        line: 'event',
        project: 'summit-works',
        event: { op: 'status_changed', issue_id: 'smt-4kd3p.20 smt-4kd3p.13' },
      },
      freshness,
    ),
    said(beadLine, { ...freshness, project: 'summit\nworks' }),
  ]) {
    const path = join(aPrivateDirectory(), 'watcher.sock')
    const watcher = await aWatcherAt(path)
    const session = watching(path)

    ;(await watcher.next()).connection.write(answer)

    expect(await session.next()).toEqual(downAt(path, 'protocol'))
    await session.stop()
  }
})

test("a socket that is not the user's own is not believed", async () => {
  const open = join(aPrivateDirectory(), 'open')
  mkdirSync(open)
  chmodSync(open, 0o777)
  const path = join(open, 'watcher.sock')
  const watcher = await aWatcherAt(path)
  let connections = 0
  watcher.server.on('connection', () => {
    connections += 1
  })
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'untrusted'))
  expect(connections).toBe(0)
})

test('something other than a socket at the path is not believed', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  writeFileSync(path, '')
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'untrusted'))
})

test("a link to the user's own socket is not believed", async () => {
  const directory = aPrivateDirectory()
  const socket = join(directory, 'watcher.sock')
  const watcher = await aWatcherAt(socket)
  let connections = 0
  watcher.server.on('connection', () => {
    connections += 1
  })
  const path = join(directory, 'link.sock')
  symlinkSync(socket, path)
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'untrusted'))
  expect(connections).toBe(0)
})

test('a link to nothing is not believed', async () => {
  const directory = aPrivateDirectory()
  const path = join(directory, 'link.sock')
  symlinkSync(join(directory, 'watcher.sock'), path)
  const session = watching(path)

  expect(await session.next()).toEqual(downAt(path, 'untrusted'))
})

test('with nowhere to find a watcher the watcher is down', async () => {
  const session = watching(undefined)

  expect(await session.next()).toEqual(letDown('nowhere'))
})

test('the pause before connecting again grows to a limit', () => {
  expect(
    [1, 2, 3, 4, 9].map((failures) => Duration.toMillis(pauseAfter(failures, timing))),
  ).toEqual([10, 20, 40, 40, 40])
})

test('a watcher that answered is tried again after the shortest pause', async () => {
  const slowly: Timing = {
    ...timing,
    firstPause: Duration.millis(20),
    longestPause: Duration.seconds(5),
  }
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const session = watching(path, slowly)
  for (let refused = 0; refused < 4; refused += 1) {
    expect(await session.next()).toEqual(downAt(path, 'refused'))
  }

  const watcher = await aWatcherAt(path)
  ;(await watcher.next()).connection.end(said(beadLine, freshness))
  expect(await session.next()).toEqual(answerHeard)
  expect(await session.next()).toEqual(downAt(path, 'closed'))
  const wentDown = Date.now()
  await watcher.next()

  expect(Date.now() - wentDown).toBeLessThan(200)
})

test('a watcher that hangs up before answering every watch is tried again after a growing pause', async () => {
  const slowly: Timing = {
    ...timing,
    firstPause: Duration.millis(50),
    longestPause: Duration.seconds(5),
  }
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path, slowly)
  watching()
  await watcher.next()
  watching(theWatcher.bead(harbourBead))
  await watcher.next()

  const pauses: number[] = []
  let hungUpAt = 0
  for (let connection = 0; connection < 4; connection += 1) {
    const answering = await watcher.nextConnection()
    if (connection > 0) pauses.push(Date.now() - hungUpAt)
    answering.end(said(freshness))
    hungUpAt = Date.now()
  }

  expect(pauses[2]).toBeGreaterThanOrEqual(150)
})

test('a watcher that hangs up after answering only the watch on every project is tried again after a growing pause, however many projects it answers', async () => {
  const slowly: Timing = {
    ...timing,
    firstPause: Duration.millis(50),
    longestPause: Duration.seconds(5),
  }
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path, slowly)
  watching()
  await watcher.next()
  watching(theWatcher.everyProject)
  await watcher.nextEveryProject()

  const pauses: number[] = []
  let hungUpAt = 0
  for (let connection = 0; connection < 4; connection += 1) {
    const answering = await watcher.nextConnection()
    if (connection > 0) pauses.push(Date.now() - hungUpAt)
    answering.end(said(freshness, harbourFreshness))
    hungUpAt = Date.now()
  }

  expect(pauses[2]).toBeGreaterThanOrEqual(150)
})

test('the watch that opened the shared connection does not cut short the pause once it is down', async () => {
  const slowly: Timing = {
    ...timing,
    firstPause: Duration.millis(300),
    longestPause: Duration.seconds(5),
  }
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const told = Effect.runSync(Queue.unbounded<Heard>())
  const scope = Scope.makeUnsafe()
  cleanUp.push(() => Effect.runPromise(Scope.close(scope, Exit.void)))
  Effect.runFork(
    Effect.gen(function* () {
      const theWatcher = yield* shareTheWatcher(
        yield* SubscriptionRef.make<SessionId | undefined>(undefined),
      )
      yield* theWatcher.bead(bead).pipe(Stream.runForEach((heard) => Queue.offer(told, heard)))
    }).pipe(Scope.provide(scope), at(path, slowly), Effect.provide(NodeFileSystem.layer)),
  )

  ;(await watcher.next()).connection.end()
  expect(await Effect.runPromise(Queue.take(told))).toEqual(downAt(path, 'closed'))
  const wentDown = Date.now()
  await watcher.next()

  expect(Date.now() - wentDown).toBeGreaterThanOrEqual(250)
})

test('a watch that stops closes its connection and is not tried again', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const session = watching(path)

  const { connection } = await watcher.next()
  const closed = new Promise((resolve) => connection.on('close', resolve))
  await session.stop()
  await closed
  await pause(Duration.toMillis(timing.longestPause) * 3)

  expect(session.heard()).toEqual([])
})

test('a watch stopped as it hears its watcher is down is not tried again', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  let connections = 0
  watcher.server.on('connection', () => {
    connections += 1
  })

  const told = firstHeard(path, 1)
  ;(await watcher.next()).connection.end()
  expect(await told).toEqual([downAt(path, 'closed')])
  await pause(Duration.toMillis(timing.longestPause) * 3)

  expect(connections).toBe(1)
})

test('a watch stopped as it hears a batch closes its connection', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const told = firstHeard(path, 1)
  const { connection } = await watcher.next()
  const closed = new Promise((resolve) => connection.on('close', resolve))
  connection.write(said(beadLine, freshness, beadLine, freshness))

  expect(await told).toEqual([answerHeard])
  await closed
})

// ---- one connection for every watch ----------------------------------------

const harbourBead = { project: aProject('harbour'), id: anId('hbr-7') }
const harbourLine = {
  ...beadLine,
  project: 'harbour',
  row: { id: 'hbr-7', title: 'the quay lights stay on', status: 'open' },
}
const harbourFreshness = { ...freshness, project: 'harbour' }
/** What a watch on the harbour bead hears of `harbourLine`. */
const harbourHeard = Result.succeed({
  is: 'answer',
  lines: [
    {
      ...beadHeard,
      project: aProject('harbour'),
      row: { id: anId('hbr-7'), title: 'the quay lights stay on', status: aStatus('open') },
    },
  ],
  freshness: { ...freshnessHeard, project: aProject('harbour') },
} as const)
/** A freshness line from a watcher that takes an `unwatch` line. */
const takingUnwatch = { ...freshness, unwatch: true }
const otherBead = { project: aProject('summit-works'), id: anId('smt-4kd3p.13') }
const otherLine = { ...beadLine, row: { ...beadLine.row, id: 'smt-4kd3p.13' } }

test('every watch a session makes shares one connection to the watcher', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)

  watching()
  const first = await watcher.next()
  watching(theWatcher.bead(harbourBead))
  const second = await watcher.next()
  watching(theWatcher.everyProject)
  const everyProject = await watcher.nextEveryProject()

  expect(first.asked).toBe(asked)
  expect(second.asked).toBe('watch harbour hbr-7\n')
  expect(second.connection).toBe(first.connection)
  expect(everyProject.connection).toBe(first.connection)
  expect(watcher.connections()).toBe(1)
})

test('every watch the shared connection lets down hears that it went down at one time', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const { connection } = await watcher.next()
  const harbour = watching(theWatcher.bead(harbourBead))
  await watcher.next()

  connection.end()
  const one = await summitWorks.next()
  const other = await harbour.next()

  const when = (heard: Heard) => (Result.isFailure(heard) ? heard.failure.at : undefined)
  expect(one).toEqual(downAt(path, 'closed'))
  expect(other).toEqual(downAt(path, 'closed'))
  expect(when(one)).toBeNumber()
  expect(when(other)).toBe(when(one) as number)
})

test('the shared connection numbers each time it goes down, in order, and keeps the latest', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const numberOf = (heard: Heard) => (Result.isFailure(heard) ? heard.failure.failure : undefined)
  const refused = [numberOf(await summitWorks.next())]
  const watcher = await aWatcherAt(path)
  const { connection } = await watcher.next()
  connection.end()
  for (;;) {
    const heard = await summitWorks.next()
    refused.push(numberOf(heard))
    if (Result.isFailure(heard) && heard.failure.why instanceof SocketDown) {
      if (heard.failure.why.why === 'closed') break
    }
  }
  await watcher.next()

  expect(refused).toEqual(refused.map((_, index) => index + 1))
  expect((await Effect.runPromise(theWatcher.lastDown))?.failure).toBe(refused.length)
})

test("each bead hears only what is said of it, closed by its own project's freshness line", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const { connection } = await watcher.next()
  const harbour = watching(theWatcher.bead(harbourBead))
  await watcher.next()
  const everyProject = watching(theWatcher.everyProject)
  await watcher.nextEveryProject()

  connection.write(said(beadLine, otherLine, freshness, harbourLine, harbourFreshness))

  expect(await summitWorks.next()).toEqual(answerHeard)
  expect(await harbour.next()).toEqual(harbourHeard)
  expect(await everyProject.next()).toEqual(
    Result.succeed({
      is: 'answer',
      lines: [beadHeard, { ...beadHeard, row: { ...beadHeard.row, id: otherBead.id } }],
      freshness: freshnessHeard,
    }),
  )
  expect(summitWorks.heard()).toEqual([])
  expect(harbour.heard()).toEqual([])
})

test("a project's lines wait for its own freshness line, whatever another project's says first", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const { connection } = await watcher.next()
  const harbour = watching(theWatcher.bead(harbourBead))
  await watcher.next()

  connection.write(said(harbourLine, beadLine, freshness, harbourFreshness))

  expect(await summitWorks.next()).toEqual(answerHeard)
  expect(await harbour.next()).toEqual(harbourHeard)
})

test('a refusal reaches only the watch whose line it refused', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const { connection } = await watcher.next()
  const harbour = watching(theWatcher.bead(harbourBead))
  await watcher.next()

  const refused = {
    line: 'refused',
    asked: 'watch harbour hbr-7',
    reason: 'unknown-project',
  } as const
  connection.write(said(refused, beadLine, freshness))

  expect(await harbour.next()).toEqual(Result.succeed({ is: 'refused', refused }))
  expect(await summitWorks.next()).toEqual(answerHeard)
  expect(harbour.heard()).toEqual([])
})

test('a bead the connection last heard was gone is answered by a watcher that takes unwatch, not by that', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const everyProject = watching(theWatcher.everyProject)
  const { connection } = await watcher.nextEveryProject()
  connection.write(said(beadLine, takingUnwatch))
  await everyProject.next()
  connection.write(said({ line: 'gone', project: 'summit-works', id: bead.id }, takingUnwatch))
  await everyProject.next()

  const session = watching()
  await watcher.next()
  connection.write(said(takingUnwatch))

  expect(await session.next()).toEqual(
    Result.succeed({ is: 'answer', lines: [], freshness: { ...freshnessHeard, unwatch: true } }),
  )
})

test('a connection opens with the watch on every project, so that watch hears each project whole first', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const arrived: string[] = []
  void watcher
    .nextConnection()
    .then((connection) => connection.on('data', (chunk: string) => arrived.push(chunk)))

  watching()
  watching(theWatcher.everyProject)
  await watcher.next()
  await watcher.nextEveryProject()

  expect(arrived.join('')).toBe(`watch\n${asked}`)
})

test('a watch started while the connection opens goes after the lines it opens with', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const arrived: string[] = []
  void watcher
    .nextConnection()
    .then((connection) => connection.on('data', (chunk: string) => arrived.push(chunk)))

  watching()
  await new Promise((later) => setTimeout(later, 0))
  watching(theWatcher.everyProject)
  await watcher.next()
  await watcher.nextEveryProject()

  expect(arrived.join('')).toBe(`${asked}watch\n`)
})

test("a bead the connection has already heard of is answered with that, at its project's next freshness line", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const everyProject = watching(theWatcher.everyProject)
  const { connection } = await watcher.nextEveryProject()
  connection.write(said(beadLine, freshness))
  await everyProject.next()

  const session = watching()
  await watcher.next()
  connection.write(said(freshness))

  expect(await session.next()).toEqual(answerHeard)
})

test('a watch on every project that joins the connection is answered with the beads it has already heard', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const session = watching()
  const { connection } = await watcher.next()
  connection.write(said(beadLine, freshness))
  await session.next()

  const everyProject = watching(theWatcher.everyProject)
  await watcher.nextEveryProject()
  connection.write(said(freshness))

  expect(await everyProject.next()).toEqual(answerHeard)
})

test('a bead an older watcher has said is gone is watched on a new connection, which that watcher answers afresh', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const everyProject = watching(theWatcher.everyProject)
  const first = await watcher.nextEveryProject()
  first.connection.write(said(beadLine, freshness))
  await everyProject.next()
  first.connection.write(said({ line: 'gone', project: 'summit-works', id: bead.id }, freshness))
  await everyProject.next()

  watching()
  const again = await watcher.next()

  expect(again.connection).not.toBe(first.connection)
})

test('a bead heard on a connection that closed is not handed to the next one', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const everyProject = watching(theWatcher.everyProject)
  const { connection } = await watcher.nextEveryProject()
  connection.write(said(beadLine, freshness))
  await everyProject.next()
  const session = watching()
  await watcher.next()

  connection.end()
  expect(await session.next()).toEqual(downAt(path, 'closed'))
  const again = await watcher.next()
  again.connection.write(said(freshness))

  expect(await session.next()).toEqual(
    Result.succeed({ is: 'answer', lines: [], freshness: freshnessHeard }),
  )
})

test('a watch that stops is taken back with an unwatch line, where the watcher takes one', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  const summitWorks = watching()
  const { connection } = await watcher.next()
  const other = watching(theWatcher.bead(otherBead))
  await watcher.next()
  connection.write(said(beadLine, otherLine, takingUnwatch))
  await summitWorks.next()
  await other.next()

  await summitWorks.stop()
  const unwatched = await watcher.nextUnwatch()
  connection.write(said(otherLine, beadLine, takingUnwatch))

  expect(unwatched.asked).toBe('unwatch summit-works smt-4kd3p.20\n')
  expect(unwatched.connection).toBe(connection)
  expect((await other.next())._tag).toBe('Success')
  expect(watcher.connections()).toBe(1)
})

test('a watch that stops on a watcher that takes no unwatch line opens a connection carrying the rest', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const { theWatcher, watching } = aSharedConnection(path)
  watching()
  const first = await watcher.next()
  const harbour = watching(theWatcher.bead(harbourBead))
  await watcher.next()
  watching(theWatcher.everyProject)
  await watcher.nextEveryProject()
  first.connection.write(said(beadLine, freshness))
  const closed = new Promise((resolve) => first.connection.once('close', resolve))

  await harbour.stop()
  await closed
  const again = await watcher.next()
  const everyProjectAgain = await watcher.nextEveryProject()

  expect(again.asked).toBe(asked)
  expect(everyProjectAgain.connection).toBe(again.connection)
  expect(watcher.connections()).toBe(2)
})

test("the config's projects are named by their names", async () => {
  const directory = aPrivateDirectory()
  const config = join(directory, 'config.toml')
  writeFileSync(
    config,
    '[[projects]]\nname = "summit-works"\npath = "/home/mira/summit-works"\n\n[[projects]]\nname = "harbour"\npath = "/srv/harbour"\n',
  )

  expect<readonly string[]>(await run(projectsNamedIn(config))).toEqual(['summit-works', 'harbour'])
  expect<readonly string[]>(await run(projectsNamedIn(join(directory, 'missing.toml')))).toEqual([])
})

test('a config project whose name is not one word is passed over', async () => {
  const config = join(aPrivateDirectory(), 'config.toml')
  writeFileSync(
    config,
    '[[projects]]\nname = "summit works"\npath = "/home/mira/summit-works"\n\n[[projects]]\nname = "summit\\u0085works"\npath = "/home/mira/summit-works"\n\n[[projects]]\nname = "harbour"\npath = "/srv/harbour"\n',
  )

  expect<readonly string[]>(await run(projectsNamedIn(config))).toEqual(['harbour'])
})

/** Every character Rust's `char::is_whitespace` accepts, which is what the watcher splits a line on. */
const whatTheWatcherSplitsOn = [
  ...[0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x85, 0xa0, 0x1680],
  ...Array.from({ length: 0x0b }, (_, n) => 0x2000 + n),
  ...[0x2028, 0x2029, 0x202f, 0x205f, 0x3000],
].map((code) => String.fromCodePoint(code))

test('a word holding any character the watcher splits on is refused', () => {
  for (const space of whatTheWatcherSplitsOn) {
    for (const word of [`smt${space}4kd3p`, `${space}smt`, `smt${space}`]) {
      expect(Schema.is(ProjectName)(word), JSON.stringify(word)).toBe(false)
      expect(Schema.is(BeadId)(word), JSON.stringify(word)).toBe(false)
    }
  }
})

test('a word the watcher would not split is read, but a byte order mark is still refused', () => {
  expect(Schema.is(BeadId)('smt-4kd3p.20')).toBe(true)
  expect(Schema.is(ProjectName)('summit​works')).toBe(true)
  expect(Schema.is(BeadId)('smt﻿4kd3p')).toBe(false)
})

/** Each project's answer, keyed as `askAbout` keys it. */
const answers = (each: Record<string, ProjectAnswer>) =>
  new Map(Object.entries(each).map(([project, answer]) => [aProject(project), answer]))

const asking = (path: string | undefined, projects: readonly string[], timed = timing) =>
  run(
    askAbout(
      anId('smt-4kd3p.20'),
      projects.map((project) => aProject(project)),
    ).pipe(
      Effect.catchTag('WatcherDown', ({ why }) => Effect.succeed(why)),
      at(path, timed),
    ),
  )

test('asking about a bead asks each project and hangs up once each has answered', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const answer = asking(path, ['summit-works', 'harbour', 'dunmore'])
  const { connection, asked: lines } = await watcher.next()
  const hungUp = new Promise((resolve) => connection.on('end', resolve))
  const gone = { line: 'gone', project: 'harbour', id: 'smt-4kd3p.20' } as const
  const harbourFreshness = { ...freshness, project: 'harbour' }
  const refused = {
    line: 'refused',
    asked: 'watch dunmore smt-4kd3p.20',
    reason: 'unknown-project',
  } as const
  connection.write(said({ line: 'alive' }, beadLine, freshness, gone, harbourFreshness, refused))

  expect(lines).toBe(
    'watch summit-works smt-4kd3p.20\nwatch harbour smt-4kd3p.20\nwatch dunmore smt-4kd3p.20\n',
  )
  expect(await answer).toEqual(
    answers({
      'summit-works': ProjectAnswer.Holds(),
      harbour: ProjectAnswer.Gone(),
      dunmore: ProjectAnswer.Refused({ reason: 'unknown-project' }),
    }),
  )
  await hungUp
})

test('asking a watcher that is down answers why', async () => {
  expect(await asking(undefined, ['summit-works'])).toBe('nowhere')

  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)
  const answer = asking(path, ['summit-works'])
  ;(await watcher.next()).connection.end(said(beadLine))
  expect(await answer).toEqual(new SocketDown({ at: path, why: 'closed' }))
})

test('asking a watcher whose refusal does not say what it refused answers that it speaks another protocol', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const answer = asking(path, ['summit-works'])
  ;(await watcher.next()).connection.write(said({ line: 'refused', reason: 'unknown-project' }))

  expect(await answer).toEqual(new SocketDown({ at: path, why: 'protocol' }))
})

test('asking about a bead in no project asks nothing', async () => {
  expect(await asking(undefined, [])).toEqual(new Map())
})

test("asking about a bead takes each project's answer and nothing it says after", async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const answer = asking(path, ['summit-works', 'harbour'])
  const gone = { line: 'gone', project: 'summit-works', id: 'smt-4kd3p.20' } as const
  const harbourFreshness = { ...freshness, project: 'harbour' }
  ;(await watcher.next()).connection.write(
    said(beadLine, freshness, gone, freshness, harbourFreshness),
  )

  expect(await answer).toEqual(
    answers({ 'summit-works': ProjectAnswer.Holds(), harbour: ProjectAnswer.NotReadYet() }),
  )
})

test('asking about a bead takes the reason from the freshness line of a project it never read', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const answer = asking(path, ['summit-works', 'harbour'])
  const harbourUnreachable = {
    ...freshness,
    project: 'harbour',
    as_of: null,
    tracker: { unreachable: { reason: 'unavailable' } },
  }
  ;(await watcher.next()).connection.write(said(beadLine, freshness, harbourUnreachable))

  expect(await answer).toEqual(
    answers({
      'summit-works': ProjectAnswer.Holds(),
      harbour: ProjectAnswer.Unreachable({ reason: 'unavailable' }),
    }),
  )
})

test('asking about a bead stops waiting in time, and names the projects that did not answer', async () => {
  const path = join(aPrivateDirectory(), 'watcher.sock')
  const watcher = await aWatcherAt(path)

  const answer = asking(path, ['summit-works', 'harbour'], answeringWithin)
  const { connection } = await watcher.next()
  const hungUp = new Promise((resolve) => connection.on('close', resolve))
  connection.write(said(beadLine, freshness))
  const alive = setInterval(
    () => connection.write(said({ line: 'alive' })),
    Duration.toMillis(answeringWithin.answeredWithin) / 4,
  )
  cleanUp.push(() => clearInterval(alive))

  expect(await answer).toEqual(
    answers({ 'summit-works': ProjectAnswer.Holds(), harbour: ProjectAnswer.Unanswered() }),
  )
  await hungUp
})
