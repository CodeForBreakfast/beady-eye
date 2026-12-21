import { afterEach, expect, test } from 'bun:test'
import {
  chmodSync,
  existsSync,
  linkSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  statSync,
  writeFileSync,
} from 'node:fs'
import { join } from 'node:path'
import { NodeFileSystem } from '@effect/platform-node'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js'
import { Duration, Effect, FileSystem, Layer, Scheduler, Schema, Stream } from 'effect'
import { heldCommentsKept } from './news'
import { buildServer } from './server'
import {
  anId,
  aPrivateDirectory,
  aProject,
  aWatcherAt,
  type Connection,
  cleanUp,
  cleanUpAfterEach,
  said,
  someWatches,
  watchesReading,
} from './test-watcher'
import { SessionId, type Timing } from './watcher'

afterEach(cleanUpAfterEach)

const timing: Timing = {
  wedgedAfter: Duration.millis(5_000),
  firstPause: Duration.millis(10),
  longestPause: Duration.millis(40),
  answeredWithin: Duration.seconds(30),
  quietFor: Duration.millis(300),
}
/** How a message saying the watcher is down ends where connecting again can
 * mend it, and where it cannot. */
const keptTrying = [
  'Their watches are kept, and this session will be told when the watcher is back.',
  'Nothing needs doing, since the plugin keeps trying to connect.',
  'Until it is back, a change to these beads reaches this session only when it reads them with bd.',
]
const tellTheUser = [
  'Their watches are kept, and this session will be told when the watcher is back.',
  'Connecting again will not mend this, so tell the user.',
  'Until it is back, a change to these beads reaches this session only when it reads them with bd.',
]
/** How a message saying the watcher cannot reach a tracker ends. */
const trackerKeptTrying = [
  'This session will be told when it can.',
  'Nothing needs doing, since the watcher keeps trying. Until then bd may not reach the tracker either.',
]

/** A deadline short enough to wait out, for a test about the deadline. */
const answeringWithin = { ...timing, answeredWithin: Duration.seconds(2) }
const session = Schema.decodeSync(SessionId)('6f1c2d3e-4a5b-4c6d-8e7f-901234567890')

const beadLine = (project: string) => ({
  line: 'bead',
  project,
  ready: false,
  blocked_by: ['smt-4kd3p.13'],
  bd: { ready: false, blocked_by: ['smt-4kd3p.13'] },
  row: {
    id: 'smt-4kd3p.20',
    title: 'the daily wallpaper timer calls dms',
    status: 'blocked',
  },
})
const gone = (project: string) => ({
  line: 'gone',
  project,
  id: 'smt-4kd3p.20',
})
const freshness = (project: string) => ({
  line: 'freshness',
  project,
  as_of: '2026-08-30T10:22:14Z',
  tracker: 'ok',
  events: 'off',
  protocol: 1,
  unwatch: true,
  reach: { path: `/home/mira/${project}`, environment_command: [] },
})

const watched = 'smt-4kd3p.20 in summit-works'
const asWatched = `"the daily wallpaper timer calls dms", blocked, not ready`

interface Place {
  readonly directory: string
  readonly at: string | undefined
}

const aPlace = (): Place => {
  const directory = aPrivateDirectory()
  return { directory, at: join(directory, 'watcher.sock') }
}

/** A server of its own for a session, and a way to call its tools as that
 * session would, with the hook's session id added. */
const aServer = async (
  { directory, at }: Place,
  projects: readonly string[] = ['summit-works', 'harbour'],
  timed: Timing = timing,
) => serving(await someWatches(directory, at, projects, timed))

/** A server for a session whose watches read a bdi config that says `text`. */
const aServerReading = async ({ directory }: Place, text: string, timed: Timing = timing) => {
  const reading = await watchesReading(directory, text, timed)
  return Object.assign(await serving(reading), { config: reading.config })
}

const serving = async ({ watches, close }: Awaited<ReturnType<typeof someWatches>>) => {
  const client = new Client({ name: 'session', version: '0' })
  const messages: Message[] = []
  const waiting: ((message: Message) => void)[] = []
  client.fallbackNotificationHandler = async ({ params }) => {
    const message = params as unknown as Message
    const waiter = waiting.shift()
    if (waiter) waiter(message)
    else messages.push(message)
  }
  /** The id the plugin's hooks last left for the session. */
  let handedOver: SessionId | undefined
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair()
  await buildServer(
    watches,
    Effect.sync(() => handedOver),
  ).connect(serverSide)
  await client.connect(clientSide)
  const exit = async () => {
    await close()
    await client.close()
  }
  cleanUp.push(exit)
  /** Call the tool `name` once the hooks have left `session_id`, which is
   * the session's own id unless `given` names another or none. */
  const use = async (name: string, given: Record<string, string | undefined> = {}) => {
    const { session_id, ...args } = { session_id: session, ...given }
    handedOver = session_id === undefined ? undefined : Schema.decodeSync(SessionId)(session_id)
    const result = await client.callTool({ name, arguments: args })
    const [content] = result.content as { text: string }[]
    return { text: content?.text, refused: result.isError }
  }
  /** The next channel message the session is sent. */
  const nextMessage = () =>
    new Promise<Message>((resolve) => {
      const message = messages.shift()
      if (message) resolve(message)
      else waiting.push(resolve)
    })
  return Object.assign(use, { exit, nextMessage })
}

interface Message {
  readonly content: string
  readonly meta: Record<string, string>
}

/** What the session's file keeps, which is nothing until it is first
 * written. */
const keptFile = ({ directory }: Place, under: SessionId = session) => {
  const path = join(directory, 'beady-eye', 'watches', `${under}.json`)
  return existsSync(path) ? JSON.parse(readFileSync(path, 'utf8')) : []
}

/** The beads the session's file keeps. */
const kept = (place: Place, under: SessionId = session) =>
  keptFile(place, under).map(({ project, id }: { project: string; id: string }) => ({
    project,
    id,
  }))

test('watch answers with the bead as it stands, and keeps the watch', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection, asked } = await watcher.next()
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  expect(await answer).toEqual({
    text: `Watching ${watched}: ${asWatched}.`,
    refused: false,
  })
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
  expect(await use('watching')).toEqual({
    text: `The watcher is answering.\n- ${watched}: ${asWatched}`,
    refused: false,
  })
})

test('watch finds a bead named without its project by asking the watcher', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  const asking = await watcher.next()
  asking.connection.write(
    said(
      beadLine('summit-works'),
      freshness('summit-works'),
      gone('harbour'),
      freshness('harbour'),
    ),
  )
  const watching = await watcher.next()
  watching.connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(asking.asked).toBe('watch summit-works smt-4kd3p.20\nwatch harbour smt-4kd3p.20\n')
  expect(watching.asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  expect(await answer).toEqual({
    text: `Watching ${watched}: ${asWatched}.`,
    refused: false,
  })
})

test('watch refuses a bead named without its project that no project holds', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(gone('summit-works'), freshness('summit-works'), gone('harbour'), freshness('harbour')),
  )

  expect(await answer).toEqual({
    text: 'No project the watcher reads holds smt-4kd3p.20. Name its project.',
    refused: true,
  })
})

test('watch refuses a bead named without its project that several projects hold', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(
      beadLine('summit-works'),
      freshness('summit-works'),
      beadLine('harbour'),
      freshness('harbour'),
    ),
  )

  expect(await answer).toEqual({
    text: 'smt-4kd3p.20 is held by more than one project: summit-works, harbour. Name its project.',
    refused: true,
  })
  expect(await use('watching')).toEqual({
    text: 'This session watches no beads.',
    refused: false,
  })
})

test('watch refuses a bead the watcher refuses for another reason, and says why', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(
    said({
      line: 'refused',
      asked: `watch summit-works smt-4kd3p.20 ${session}`,
      reason: 'over-capacity',
    }),
  )

  expect(await answer).toEqual({
    text: `The watcher refused to watch ${watched}: over-capacity.`,
    refused: true,
  })
  expect(kept(place)).toEqual([])
})

test('watch refuses a project the watcher does not read', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'dunmore' })
  const { connection } = await watcher.next()
  const hungUp = new Promise((resolve) => connection.on('close', resolve))
  connection.write(
    said({
      line: 'refused',
      asked: `watch dunmore smt-4kd3p.20 ${session}`,
      reason: 'unknown-project',
    }),
  )

  expect(await answer).toEqual({
    text: 'The watcher does not read a project dunmore.',
    refused: true,
  })
  await hungUp
  expect(kept(place)).toEqual([])
})

test('watch refuses a bead its project does not hold, naming the project', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  ;(await watcher.next()).connection.write(said(gone('harbour'), freshness('harbour')))

  expect(await answer).toEqual({
    text: 'harbour holds no bead smt-4kd3p.20.',
    refused: true,
  })
})

test('watching while the watcher is down is accepted, and the answer says so', async () => {
  const place = { ...aPlace(), at: undefined }
  const use = await aServer(place)

  const down =
    'The watcher is down: the bdi config names no watcher socket, and there is no runtime directory to look for one in.'
  expect(await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched} from when the watcher answers. ${down}`,
    refused: false,
  })
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
  expect((await use('watching')).text).toBe(
    `${down} Each bead's status is the last one known.\n- ${watched}: not heard of yet`,
  )
})

test('a socket nobody listens at and one nobody could believe are told apart', async () => {
  const nothing = aPlace()
  const notASocket = aPlace()
  writeFileSync(notASocket.at as string, '')

  for (const [place, why] of [
    [nothing, 'nothing there took the connection'],
    [
      notASocket,
      "the file there is not believed, because it is a link, is not a socket, is not the user's own, or is under a directory somebody else may write to",
    ],
  ] as const) {
    const use = await aServer(place)
    expect(await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
      text: `Watching ${watched} from when the watcher answers. The watcher at ${place.at} is down: ${why}.`,
      refused: false,
    })
  }
})

test("a session's watches are kept by replacing its file, never by writing into it", async () => {
  const place = { ...aPlace(), at: undefined }
  const use = await aServer(place)
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const file = join(place.directory, 'beady-eye', 'watches', `${session}.json`)
  const before = join(place.directory, 'before.json')
  linkSync(file, before)

  await use('watch', { id: 'hbr-2', project: 'harbour' })

  expect(JSON.parse(readFileSync(before, 'utf8'))).toEqual([
    { project: 'summit-works', id: 'smt-4kd3p.20' },
  ])
  expect(kept(place)).toEqual([
    { project: 'summit-works', id: 'smt-4kd3p.20' },
    { project: 'harbour', id: 'hbr-2' },
  ])
})

test("watch refuses to find a bead's project where a project's tracker is unreachable, and says why", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(beadLine('summit-works'), freshness('summit-works'), {
      ...freshness('harbour'),
      as_of: null,
      tracker: { unreachable: { reason: 'unavailable' } },
    }),
  )

  expect(await answer).toEqual({
    text: 'The watcher cannot reach harbour (unavailable), so it cannot say which project holds smt-4kd3p.20. Name its project.',
    refused: true,
  })
})

test("watch refuses to find a bead's project where a project does not answer in time", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place, undefined, answeringWithin)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(beadLine('summit-works'), freshness('summit-works')),
  )

  expect(await answer).toEqual({
    text: 'The watcher has not read harbour yet, so it cannot say which project holds smt-4kd3p.20. Name its project.',
    refused: true,
  })
})

const refusedSummitWorks = {
  line: 'refused',
  asked: 'watch summit-works smt-4kd3p.20',
  reason: 'unknown-project',
}
const whyRefusedSummitWorks =
  'The watcher refused to look in summit-works (unknown-project), so it cannot say which project holds smt-4kd3p.20. Name its project.'

test("watch refuses to find a bead's project where the watcher refused a project, and says why", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(refusedSummitWorks, gone('harbour'), freshness('harbour')),
  )

  expect(await answer).toEqual({ text: whyRefusedSummitWorks, refused: true })
})

test('watch does not take the one project that holds a bead as its holder while the watcher refused another', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const answer = use('watch', { id: 'smt-4kd3p.20' })
  ;(await watcher.next()).connection.write(
    said(refusedSummitWorks, beadLine('harbour'), freshness('harbour')),
  )

  expect(await answer).toEqual({ text: whyRefusedSummitWorks, refused: true })
  expect(await use('watching')).toEqual({
    text: 'This session watches no beads.',
    refused: false,
  })
})

test('a watch is kept only once it is accepted', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)

  const waiting = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const first = await watcher.next()
  const answered = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  ;(await watcher.next()).connection.write(said(beadLine('harbour'), freshness('harbour')))
  await answered

  expect(kept(place)).toEqual([{ project: 'harbour', id: 'smt-4kd3p.20' }])
  first.connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await waiting
  expect(kept(place)).toEqual([
    { project: 'summit-works', id: 'smt-4kd3p.20' },
    { project: 'harbour', id: 'smt-4kd3p.20' },
  ])
})

test("watch refuses to find a bead's project while the watcher is down", async () => {
  const use = await aServer({ ...aPlace(), at: undefined })

  expect(await use('watch', { id: 'smt-4kd3p.20' })).toEqual({
    text: 'The watcher is down, so the project holding smt-4kd3p.20 cannot be found: the bdi config names no watcher socket, and there is no runtime directory to look for one in. Name its project to watch it from when the watcher answers.',
    refused: true,
  })
})

const notToml = '[watcher]\nsocket = \n'
const whyNotToml = 'Invalid TOML document: invalid value, at line 2, column 10'

test("watch refuses to find a bead's project while the bdi config cannot be read, and says why", async () => {
  const use = await aServerReading(aPlace(), notToml)

  expect(await use('watch', { id: 'smt-4kd3p.20' })).toEqual({
    text: `The project holding smt-4kd3p.20 cannot be found, because the bdi config at ${use.config} cannot be read: ${whyNotToml}. Name its project.`,
    refused: true,
  })
})

test('watch blames the bdi config, not the watcher, when only its project list cannot be read', async () => {
  const use = await aServerReading(
    aPlace(),
    '[watcher]\nsocket = "/run/user/1000/beady-eye/watcher.sock"\n\n[[projects]]\npath = "/work/summit-works"\n',
  )

  const answer = await use('watch', { id: 'smt-4kd3p.20' })

  expect(answer).toEqual({
    text: `The project holding smt-4kd3p.20 cannot be found, because the bdi config at ${use.config} cannot be read: Missing key at ["projects"][0]["name"]. Name its project.`,
    refused: true,
  })
})

test('watching while the bdi config cannot be read is accepted, and says the config is why the watcher is down', async () => {
  const place = aPlace()
  const use = await aServerReading(place, notToml)

  expect(await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched} from when the watcher answers. The watcher is down: the bdi config at ${use.config} cannot be read: ${whyNotToml}.`,
    refused: false,
  })
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test('watching a watched bead again keeps the watch, though the bead has gone', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await answer

  connection.write(said(gone('summit-works'), freshness('summit-works')))
  while (!(await use('watching')).text?.includes('gone')) await Bun.sleep(5)

  expect(await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched}: gone from its tracker.`,
    refused: false,
  })
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test('a watch unwatched before the watcher answers says so', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  await watcher.next()

  await use('unwatch', { id: 'smt-4kd3p.20' })

  expect(await answer).toEqual({
    text: `${watched} was unwatched before the watcher answered.`,
    refused: true,
  })
  expect(kept(place)).toEqual([])
})

test('a session watching many beads holds one connection to the watcher', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const ids = ['smt-4kd3p.20', 'smt-4kd3p.21', 'smt-4kd3p.22', 'smt-4kd3p.23']

  for (const id of ids) {
    const answer = use('watch', { id, project: 'summit-works' })
    const { connection } = await watcher.next()
    const bead = beadLine('summit-works')
    connection.write(said({ ...bead, row: { ...bead.row, id } }, freshness('summit-works')))
    expect((await answer).refused).toBe(false)
  }
  await watcher.nextEveryProject()

  expect(kept(place)).toHaveLength(ids.length)
  expect(watcher.connections()).toBe(1)
})

test('unwatch takes the watch back from the watcher and forgets it', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await answer

  expect(await use('unwatch', { id: 'smt-4kd3p.20' })).toEqual({
    text: `Stopped watching ${watched}.`,
    refused: false,
  })
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
  expect(kept(place)).toEqual([])
  expect((await use('watching')).text).toBe('This session watches no beads.')
})

test('unwatch refuses a bead the session does not watch, or watches in several projects', async () => {
  const use = await aServer({ ...aPlace(), at: undefined })

  expect(await use('unwatch', { id: 'smt-4kd3p.20' })).toEqual({
    text: 'This session does not watch smt-4kd3p.20.',
    refused: true,
  })
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  await use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  expect(await use('unwatch', { id: 'smt-4kd3p.20' })).toEqual({
    text: 'This session watches smt-4kd3p.20 in more than one project: summit-works, harbour. Name its project.',
    refused: true,
  })
  expect(await use('unwatch', { id: 'smt-4kd3p.20', project: 'harbour' })).toEqual({
    text: 'Stopped watching smt-4kd3p.20 in harbour.',
    refused: false,
  })
})

/** The connections made to `watcher` that ask it for anything but every
 * project, which a session asks for to follow the work it holds. */
const beadConnectionsTo = (watcher: Awaited<ReturnType<typeof aWatcherAt>>) => {
  const connections = { counted: 0 }
  watcher.server.on('connection', (connection) =>
    connection.once('data', (asked) => {
      if (String(asked) !== 'watch\n') connections.counted++
    }),
  )
  return connections
}

test("a bead's id or project with a space in it is refused, and never reaches the watcher", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const connections = beadConnectionsTo(watcher)
  const use = await aServer(place)

  for (const tool of ['watch', 'unwatch']) {
    for (const args of <Record<string, string>[]>[
      { id: 'smt-4kd3p.20\nwatch harbour' },
      { id: 'smt-4kd3p.20', project: 'summit works' },
      { id: 'smt-4kd3p.20\u0085watch harbour' },
      { id: 'smt-4kd3p.20', project: 'summit\u0085works' },
      {},
    ]) {
      expect(await use(tool, args)).toEqual({
        text: "A bead's id and project are each one word with no space in it.",
        refused: true,
      })
    }
  }
  expect(connections.counted).toBe(0)
})

test('a kept watch whose project or id is not one word is not watched', async () => {
  for (const bead of [
    { project: 'summit works', id: 'smt-4kd3p.20' },
    { project: 'summit\u0085works', id: 'smt-4kd3p.20' },
    { project: 'summit-works', id: 'smt-4kd3p.20\u0085watch harbour smt-4kd3p.13' },
    { project: 'summit-works', id: 'smt-4kd3p.20\nwatch harbour smt-4kd3p.13' },
  ]) {
    const place = aPlace()
    mkdirSync(join(place.directory, 'beady-eye', 'watches'), { recursive: true })
    writeFileSync(
      join(place.directory, 'beady-eye', 'watches', `${session}.json`),
      JSON.stringify([bead]),
    )
    const watcher = await aWatcherAt(place.at as string)
    const connections = beadConnectionsTo(watcher)
    const use = await aServer(place)

    expect(await use('watching')).toEqual({
      text: 'This session watches no beads.',
      refused: false,
    })
    await Bun.sleep(Duration.toMillis(timing.firstPause) * 5)
    expect(connections.counted).toBe(0)
  }
})

test("a server started again watches what the session watched once it learns the session's id", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const before = await aServer(place)
  const answer = before('watch', {
    id: 'smt-4kd3p.20',
    project: 'summit-works',
  })
  ;(await watcher.next()).connection.write(
    said(beadLine('summit-works'), freshness('summit-works')),
  )
  await answer
  await before.exit()

  const after = await aServer(place)
  const listed = after('watching')
  const { connection, asked } = await watcher.next()

  expect(asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  expect((await listed).text).toBe(
    `The watcher has not answered yet. Each bead's status is the last one known.\n- ${watched}: ${asWatched}`,
  )
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  expect(await after('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched}: ${asWatched}.`,
    refused: false,
  })
  expect((await after('watching')).text).toBe(
    `The watcher is answering.\n- ${watched}: ${asWatched}`,
  )
})

test("calls that arrive together all see the session's watches restored", async () => {
  const place = { ...aPlace(), at: undefined }
  mkdirSync(join(place.directory, 'beady-eye', 'watches'), { recursive: true })
  writeFileSync(
    join(place.directory, 'beady-eye', 'watches', `${session}.json`),
    JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20' }]),
  )
  const use = await aServer(place)

  const [listed, unwatched] = await Promise.all([
    use('watching'),
    use('unwatch', { id: 'smt-4kd3p.20' }),
  ])

  expect(listed.text).toContain(`- ${watched}: not heard of yet`)
  expect(unwatched).toEqual({
    text: `Stopped watching ${watched}.`,
    refused: false,
  })
})

/** Give the session a kept file holding `content`. */
const aKeptFile = ({ directory }: Place, content: string, under: SessionId = session) => {
  const watches = join(directory, 'beady-eye', 'watches')
  mkdirSync(watches, { recursive: true })
  const file = join(watches, `${under}.json`)
  writeFileSync(file, content)
  return file
}

/** The files a kept file the plugin could not read was moved aside to. */
const setAside = ({ directory }: Place) => {
  const watches = join(directory, 'beady-eye', 'watches')
  return readdirSync(watches)
    .filter((name) => name.startsWith(`${session}.json.unreadable-`))
    .map((name) => join(watches, name))
}

const unreadable = 'The watches this session kept could not be read: '

test('a session with no kept file watches nothing and is told nothing of it', async () => {
  const place = { ...aPlace(), at: undefined }
  const use = await aServer(place)

  expect(await use('watching')).toEqual({ text: 'This session watches no beads.', refused: false })
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })

  expect((await use.nextMessage()).meta).toEqual({ watcher: 'down' })
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test('a kept file that does not decode is moved aside and the session told, not written over', async () => {
  const place = { ...aPlace(), at: undefined }
  aKeptFile(place, '[{"project": "summit-works"')
  const use = await aServer(place)

  expect(await use('watching')).toEqual({ text: 'This session watches no beads.', refused: false })
  const { content, meta } = await use.nextMessage()
  const [aside] = setAside(place)

  expect(meta).toEqual({ watches: 'unreadable' })
  expect(content).toStartWith(unreadable)
  expect(content).toEndWith(
    `\nThe file was moved to ${aside}, and this session watches none of the beads it named. Watch again each bead the session still waits on.`,
  )
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  expect(readFileSync(aside as string, 'utf8')).toBe('[{"project": "summit-works"')
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test('a kept file whose comment count is not a whole number of comments is moved aside and the session told', async () => {
  for (const comments of [-3, 2.5]) {
    const place = { ...aPlace(), at: undefined }
    const told = { is: 'bead', title: 'a title', status: 'open', ready: false, comments }
    aKeptFile(place, JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20', told }]))
    const use = await aServer(place)

    expect(await use('watching')).toEqual({
      text: 'This session watches no beads.',
      refused: false,
    })
    expect((await use.nextMessage()).meta).toEqual({ watches: 'unreadable' })
    expect(setAside(place)).toHaveLength(1)
    await use.exit()
  }
})

test('a kept file that cannot be read is moved aside and the session told, not written over', async () => {
  const place = { ...aPlace(), at: undefined }
  const file = aKeptFile(place, JSON.stringify([{ project: 'harbour', id: 'hbr-2' }]))
  chmodSync(file, 0o000)
  const use = await aServer(place)

  expect(await use('watching')).toEqual({ text: 'This session watches no beads.', refused: false })
  const { content, meta } = await use.nextMessage()
  const [aside] = setAside(place)

  expect(meta).toEqual({ watches: 'unreadable' })
  expect(content).toStartWith(`${unreadable}PermissionDenied`)
  expect(content).toContain(`\nThe file was moved to ${aside}, `)
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  chmodSync(aside as string, 0o600)
  expect(JSON.parse(readFileSync(aside as string, 'utf8'))).toEqual([
    { project: 'harbour', id: 'hbr-2' },
  ])
})

test('a kept file that cannot be read or moved aside is told of before anything writes over it', async () => {
  const place = { ...aPlace(), at: undefined }
  aKeptFile(place, 'not json')
  refuseWrites(place)
  const use = await aServer(place)

  expect(await use('watching')).toEqual({ text: 'This session watches no beads.', refused: false })
  const { content, meta } = await use.nextMessage()

  expect(meta).toEqual({ watches: 'unreadable' })
  expect(content).toStartWith(unreadable)
  expect(content).toContain('\nIt could not be moved aside: PermissionDenied')
  expect(content).toEndWith(
    '. This session watches none of the beads it named, and its next watch or unwatch writes over the file.',
  )
  expect(setAside(place)).toEqual([])
  expect(
    readFileSync(join(place.directory, 'beady-eye', 'watches', `${session}.json`), 'utf8'),
  ).toBe('not json')
})

const cleared = Schema.decodeSync(SessionId)('0e1d2c3b-4a59-4876-9543-210fedcba987')

test('a session given a new id watches from it, and keeps its watches under it', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const before = await watcher.next()
  before.connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await answer
  const closed = new Promise((resolve) => before.connection.once('close', resolve))

  const listed = await use('watching', { session_id: cleared })
  const after = await watcher.next()
  after.connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(listed.text).toBe(`The watcher is answering.\n- ${watched}: ${asWatched}`)
  expect(after.asked).toBe(`watch summit-works smt-4kd3p.20 ${cleared}\n`)
  await closed
  expect(kept(place, cleared)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
  expect(await use('watching', { session_id: cleared })).toEqual(listed)
})

test("a watch made before the session's id is known names it once it is", async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', {
    id: 'smt-4kd3p.20',
    project: 'summit-works',
    session_id: undefined,
  })
  const before = await watcher.next()
  before.connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await answer

  await use('watching')
  const after = await watcher.next()

  expect(before.asked).toBe('watch summit-works smt-4kd3p.20\n')
  expect(after.asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
})

test('a session resumed into another id watches what that id watched too', async () => {
  const place = { ...aPlace(), at: undefined }
  mkdirSync(join(place.directory, 'beady-eye', 'watches'), { recursive: true })
  writeFileSync(
    join(place.directory, 'beady-eye', 'watches', `${cleared}.json`),
    JSON.stringify([{ project: 'harbour', id: 'hbr-2' }]),
  )
  const use = await aServer(place)
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })

  const listed = await use('watching', { session_id: cleared })

  expect(listed.text).toContain(`- ${watched}: not heard of yet`)
  expect(listed.text).toContain('- hbr-2 in harbour: not heard of yet')
  expect(kept(place, cleared)).toEqual([
    { project: 'summit-works', id: 'smt-4kd3p.20' },
    { project: 'harbour', id: 'hbr-2' },
  ])
})

test('every watch is accepted by a watcher predating agent sessions, restored ones too', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string, { predatingAgentSessions: true })
  const before = await aServer(place)
  const answer = before('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const watching = await watcher.next()
  watching.connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(watching.asked).toBe(
    `watch summit-works smt-4kd3p.20 ${session}\nwatch summit-works smt-4kd3p.20\n`,
  )
  expect(await answer).toEqual({ text: `Watching ${watched}: ${asWatched}.`, refused: false })
  await before.exit()

  const after = await aServer(place)
  const listed = after('watching')
  const restored = await watcher.next()
  restored.connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(restored.asked).toBe(watching.asked)
  expect((await listed).text).toContain(`- ${watched}: ${asWatched}`)
  expect(await after('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched}: ${asWatched}.`,
    refused: false,
  })
})

/** The bead as `beadLine` has it in summit-works, with `changes` made to it. */
const theBead = (changes: { ready?: boolean; row?: Record<string, unknown> } = {}) => {
  const bead = beadLine('summit-works')
  return {
    ...bead,
    ready: changes.ready ?? bead.ready,
    row: { ...bead.row, comment_count: 0, ...changes.row },
  }
}

const commented = (author: string, text: string) => ({
  line: 'event',
  project: 'summit-works',
  event: {
    seq: 412,
    ts: '2026-08-30T10:21:02Z',
    op: 'comment',
    issue_id: 'smt-4kd3p.20',
    actor: author,
    issue: { id: 'smt-4kd3p.20', status: 'blocked' },
    comment: { author, text, created_at: '2026-08-30T10:21:02Z' },
  },
})

const journalled = { ...freshness('summit-works'), events: 'ok' }

const heading = `smt-4kd3p.20 in summit-works, "the daily wallpaper timer calls dms", has changed.`

/** A session watching smt-4kd3p.20 in summit-works, with the connection the
 * watcher answers it on. */
const aWatchedBead = async (place: Place = aPlace()) => {
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  await answer
  return { use, watcher, connection }
}

/** What the session is sent when the bead goes from blocked to in progress.
 * A test sends it after something that should send nothing, so the next
 * message being this one says nothing came before it. */
const startedLine = theBead({ row: { status: 'in_progress' } })
const started = {
  content: `${heading}\n- Its status went from blocked to in_progress.`,
  meta: {
    project: 'summit-works',
    id: 'smt-4kd3p.20',
    status: 'in_progress',
    ready: 'false',
  },
}

test("a bead's status changing wakes the session with the old and new status", async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a row an older bd printed with null in place of its type, metadata and dependencies is read', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      theBead({
        row: { status: 'in_progress', issue_type: null, metadata: null, dependencies: null },
      }),
      freshness('summit-works'),
    ),
  )

  expect(await use.nextMessage()).toEqual(started)
})

test('a bead closing wakes the session with its close reason', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      theBead({ row: { status: 'closed', close_reason: 'guarded' } }),
      freshness('summit-works'),
    ),
  )

  expect(await use.nextMessage()).toEqual({
    content: `${heading}\n- Its status went from blocked to closed, with the reason "guarded".`,
    meta: {
      project: 'summit-works',
      id: 'smt-4kd3p.20',
      status: 'closed',
      ready: 'false',
    },
  })
})

test('a bead turning ready, and turning back, wakes the session each time', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(theBead({ ready: true }), freshness('summit-works')))
  const ready = await use.nextMessage()
  connection.write(said(theBead(), freshness('summit-works')))
  const notReady = await use.nextMessage()

  expect(ready.content).toBe(`${heading}\n- It became ready.`)
  expect(ready.meta['ready']).toBe('true')
  expect(notReady.content).toBe(`${heading}\n- It is no longer ready.`)
  expect(notReady.meta['ready']).toBe('false')
})

test('a comment wakes the session with its author and text where the project keeps a journal', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      commented('Mira Vance', 'Guard it in the parser.'),
      theBead({ row: { comment_count: 1 } }),
      journalled,
    ),
  )

  expect((await use.nextMessage()).content).toBe(
    `${heading}\n- "Mira Vance" commented: "Guard it in the parser."`,
  )
})

test('comments wake the session with how many arrived where the project keeps no journal', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(theBead({ row: { comment_count: 2 } }), freshness('summit-works')))

  expect((await use.nextMessage()).content).toBe(
    `${heading}\n- 2 comments arrived. Read them with bd.`,
  )
})

test('a bead going from its tracker wakes the session', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(gone('summit-works'), freshness('summit-works')))

  expect(await use.nextMessage()).toEqual({
    content: `${heading}\n- It has gone from its tracker.`,
    meta: {
      project: 'summit-works',
      id: 'smt-4kd3p.20',
      gone: 'true',
    },
  })
})

test('a bead whose own status is gone arrives with that status, not as one gone from its tracker', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(theBead({ row: { status: 'gone' } }), freshness('summit-works')))

  expect((await use.nextMessage()).meta).toEqual({
    project: 'summit-works',
    id: 'smt-4kd3p.20',
    status: 'gone',
    ready: 'false',
  })
})

test("a human's answer, a comment and a close in one write, wakes the session once", async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      commented('Mira Vance', 'Ship it.'),
      theBead({
        row: { status: 'closed', close_reason: 'answered', comment_count: 1 },
      }),
      journalled,
    ),
  )
  const answered = await use.nextMessage()
  connection.write(said(startedLine, freshness('summit-works')))

  expect(answered.content).toBe(
    `${heading}\n- Its status went from blocked to closed, with the reason "answered".\n- "Mira Vance" commented: "Ship it."`,
  )
  expect((await use.nextMessage()).content).toContain('from closed to in_progress')
})

test("a change to a bead's metadata, title or anything else sends nothing", async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      theBead({
        row: {
          title: 'the nightly wallpaper timer calls dms',
          metadata: { agent_pane: 'w1:p3' },
        },
      }),
      freshness('summit-works'),
    ),
  )
  connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a watcher restarting with nothing changed sends nothing', async () => {
  const { use, watcher, connection } = await aWatchedBead()

  connection.end()
  const again = await watcher.next()
  again.connection.write(said(theBead(), freshness('summit-works')))
  again.connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a bead that changed while the watcher was away wakes the session once it is back', async () => {
  const { use, watcher, connection } = await aWatchedBead()

  connection.end()
  ;(await watcher.next()).connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a server started again compares the bead with what the session was last told', async () => {
  const place = aPlace()
  const { use, watcher } = await aWatchedBead(place)
  await use.exit()

  const after = await aServer(place)
  const listed = await after('watching')
  ;(await watcher.next()).connection.write(said(startedLine, freshness('summit-works')))

  expect(listed.text).toBe(
    `The watcher has not answered yet. Each bead's status is the last one known.\n- ${watched}: ${asWatched}`,
  )
  expect(await after.nextMessage()).toEqual(started)
})

test('a comment over several lines cannot pass for a line of the message', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      commented('Mira Vance', 'Ship it.\n- Its status went from blocked to closed.'),
      theBead({ row: { comment_count: 1 } }),
      journalled,
    ),
  )

  expect((await use.nextMessage()).content).toBe(
    `${heading}\n- "Mira Vance" commented: "Ship it.\\n- Its status went from blocked to closed."`,
  )
})

test('a comment whose event line arrives after its bead line wakes the session with its text', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(theBead({ row: { comment_count: 1 } }), {
      ...freshness('summit-works'),
      events: { unreadable: 'timeout' },
    }),
  )
  const counted = await use.nextMessage()
  connection.write(said(commented('Mira Vance', 'Ship it.'), journalled))

  expect(counted.content).toBe(`${heading}\n- 1 comment arrived. Read it with bd.`)
  expect((await use.nextMessage()).content).toBe(`${heading}\n- "Mira Vance" commented: "Ship it."`)
})

test('a bead first heard of after it was watched is kept as what the session was told', async () => {
  const place = aPlace()
  const use = await aServer(place)
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const watcher = await aWatcherAt(place.at as string)
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  while (keptFile(place)[0]?.told === undefined) await Bun.sleep(5)
  await use.exit()

  const after = await aServer(place)
  await after('watching')
  const again = await watcher.next()
  again.connection.write(said(startedLine, freshness('summit-works')))

  expect(await after.nextMessage()).toEqual(started)
})

const refusedUnknownProject = {
  line: 'refused',
  asked: `watch summit-works smt-4kd3p.20 ${session}`,
  reason: 'unknown-project',
}

const refusalNews = (why: string) => ({
  content: [
    `The watcher has stopped watching ${watched}.`,
    why,
    'No change to the bead will reach this session until the watcher accepts the watch again. Unwatch it, or watch it again once the watcher can.',
  ].join('\n'),
  meta: { project: 'summit-works', id: 'smt-4kd3p.20', watch: 'refused' },
})

test('a watcher refusing a watch it had accepted wakes the session, once, saying why', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(refusedUnknownProject))
  const refused = await use.nextMessage()
  connection.write(said(refusedUnknownProject))
  connection.write(said(startedLine, freshness('summit-works')))

  expect(refused).toEqual(refusalNews('The watcher does not read a project summit-works.'))
  expect(await use.nextMessage()).toEqual(started)
})

test('a watcher refusing a watch it had accepted for another reason says that reason', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said({ ...refusedUnknownProject, reason: 'over-capacity' }))

  expect(await use.nextMessage()).toEqual(
    refusalNews(`The watcher refused to watch ${watched}: over-capacity.`),
  )
})

test('a watch refused again after the watcher took it back wakes the session again', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(refusedUnknownProject))
  await use.nextMessage()
  connection.write(said(theBead(), freshness('summit-works')))
  connection.write(said(refusedUnknownProject))

  expect(await use.nextMessage()).toEqual(
    refusalNews('The watcher does not read a project summit-works.'),
  )
})

test('a bead whose project the watcher refused for a while is compared with what the session was told', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(refusedUnknownProject))
  await use.nextMessage()
  connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

/** Make the session's file unwritable until the test ends. */
const refuseWrites = ({ directory }: Place) => {
  const watches = join(directory, 'beady-eye', 'watches')
  chmodSync(watches, 0o500)
  cleanUp.unshift(() => chmodSync(watches, 0o700))
}

test('a watch goes on being told of changes where the session file cannot be written', async () => {
  const place = aPlace()
  const { use, connection } = await aWatchedBead(place)
  refuseWrites(place)

  connection.write(said(theBead({ ready: true }), freshness('summit-works')))
  await use.nextMessage()
  connection.write(
    said(theBead({ ready: true, row: { status: 'in_progress' } }), freshness('summit-works')),
  )

  expect((await use.nextMessage()).content).toBe(
    `${heading}\n- Its status went from blocked to in_progress.`,
  )
})

test('a watch the session file cannot keep is refused, and not watched', async () => {
  const place = aPlace()
  const { use, watcher } = await aWatchedBead(place)
  refuseWrites(place)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  const { connection } = await watcher.next()
  connection.write(said(beadLine('harbour'), freshness('harbour')))

  const { text, refused } = await answer
  expect(refused).toBe(true)
  expect(text).toStartWith(
    'smt-4kd3p.20 in harbour is not watched, because the watch could not be kept: ',
  )
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch harbour smt-4kd3p.20\n')
  expect((await use('watching')).text).toBe(`The watcher is answering.\n- ${watched}: ${asWatched}`)
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test('watching a bead a server started again watches keeps it, though the session file cannot be written', async () => {
  const place = aPlace()
  const { use: before, watcher } = await aWatchedBead(place)
  await before.exit()
  const after = await aServer(place)
  const listed = after('watching')
  const { connection } = await watcher.next()
  await listed
  refuseWrites(place)
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))

  expect(await after('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).toEqual({
    text: `Watching ${watched}: ${asWatched}.`,
    refused: false,
  })
})

test('watching a bead twice at once that the session file cannot keep refuses both', async () => {
  const place = aPlace()
  const { use, watcher } = await aWatchedBead(place)
  refuseWrites(place)

  const first = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  const { connection } = await watcher.next()
  const second = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  connection.write(said(beadLine('harbour'), freshness('harbour')))

  const answers = await Promise.all([first, second])
  expect(answers.map(({ refused }) => refused)).toEqual([true, true])
  expect(answers[1]?.text).toBe(answers[0]?.text)
  expect((await use('watching')).text).toBe(`The watcher is answering.\n- ${watched}: ${asWatched}`)
})

test('watching a bead twice at once watches it once, and keeps it once', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const written: string[] = []
  const counting = Layer.effect(
    FileSystem.FileSystem,
    Effect.map(FileSystem.FileSystem, (fs) => ({
      ...fs,
      writeFileString: (path: string, data: string) => {
        written.push(path)
        return fs.writeFileString(path, data)
      },
    })),
  ).pipe(Layer.provide(NodeFileSystem.layer))
  const { watches } = await someWatches(place.directory, place.at, [], timing, counting)
  await Effect.runPromise(watches.learn(session))
  const connections: unknown[] = []
  const answering = async () => {
    for (;;) {
      const { connection } = await watcher.next()
      connections.push(connection)
      connection.write(said(beadLine('summit-works'), freshness('summit-works')))
    }
  }
  answering()

  const watch = watches.watch(anId('smt-4kd3p.20'), aProject('summit-works'))
  // Three is the fewest steps between yields with which a fiber still gets
  // anywhere, so the two calls interleave wherever either could be overtaken.
  const answers = await Effect.runPromise(
    Effect.all([watch, watch], { concurrency: 'unbounded' }).pipe(
      Effect.provideService(Scheduler.MaxOpsBeforeYield, 3),
    ),
  )

  const answer = { text: `Watching ${watched}: ${asWatched}.`, refused: false }
  expect(answers).toEqual([answer, answer])
  expect(connections).toHaveLength(1)
  expect(written).toEqual([join(place.directory, 'beady-eye', 'watches', `${session}.json.new`)])
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])
})

test.each(['watch first', 'learn first'])(
  'a watch racing the restore of the same bead watches it once (%s)',
  async (order) => {
    const place = aPlace()
    aKeptFile(place, JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20' }]))
    const watcher = await aWatcherAt(place.at as string)
    const { watches } = await someWatches(place.directory, place.at, [], timing)
    // A watch connected before the session is learned asks again naming it.
    const namingTheSession = `watch summit-works smt-4kd3p.20 ${session}\n`
    const sessionNamed = Promise.withResolvers<void>()
    const asked: string[] = []
    const answering = async () => {
      for (;;) {
        const { connection, asked: line } = await watcher.next()
        asked.push(line)
        if (line === namingTheSession) sessionNamed.resolve()
        connection.write(said(beadLine('summit-works'), freshness('summit-works')))
      }
    }
    answering()

    const watch = watches.watch(anId('smt-4kd3p.20'), aProject('summit-works'))
    const learn = watches.learn(session)
    await Effect.runPromise(
      Effect.all(order === 'watch first' ? [watch, learn] : [learn, watch], {
        concurrency: 'unbounded',
      }).pipe(Effect.provideService(Scheduler.MaxOpsBeforeYield, 3)),
    )
    await sessionNamed.promise

    expect(asked.filter((line) => line === namingTheSession)).toHaveLength(1)
  },
)

test('watches made before the session id that its file cannot keep are told of, and stay watched', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  const answer = use('watch', {
    id: 'smt-4kd3p.20',
    project: 'summit-works',
    session_id: undefined,
  })
  const { connection } = await watcher.next()
  connection.write(said(beadLine('summit-works'), freshness('summit-works')))
  await answer
  mkdirSync(join(place.directory, 'beady-eye', 'watches'), { recursive: true })
  refuseWrites(place)

  expect((await use('watching')).text).toBe(`The watcher is answering.\n- ${watched}: ${asWatched}`)
  const { content, meta } = await use.nextMessage()

  expect(meta).toEqual({ watches: 'unkept' })
  expect(content).toStartWith(
    'The watches this session made before it had its current id could not be kept: ',
  )
  expect(content).toEndWith(
    `\nThese beads are watched until the plugin stops, and the next watch or unwatch that is kept keeps them:\n- ${watched}`,
  )
})

test('an unwatch the session file cannot keep is refused, and the bead stays watched', async () => {
  const place = aPlace()
  const { use, connection } = await aWatchedBead(place)
  refuseWrites(place)

  const { text, refused } = await use('unwatch', { id: 'smt-4kd3p.20' })
  expect(refused).toBe(true)
  expect(text).toStartWith(
    `${watched} is still watched, because stopping the watch could not be kept: `,
  )
  expect(kept(place)).toEqual([{ project: 'summit-works', id: 'smt-4kd3p.20' }])

  connection.write(said(startedLine, freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(started)
})

test('a change a server saw and never told the session is told by the next server', async () => {
  const place = aPlace()
  const { use, watcher } = await aWatchedBead(place)
  await use.exit()
  const { watches, close } = await someWatches(place.directory, place.at, [], timing)
  await Effect.runPromise(watches.learn(session))
  const untold = await watcher.next()
  untold.connection.write(said(startedLine, freshness('summit-works')))
  while (!(await Effect.runPromise(watches.watching)).text.includes('in_progress')) {
    await Bun.sleep(5)
  }
  await close()

  const after = await aServer(place)
  await after('watching')
  const again = await watcher.next()
  again.connection.write(said(startedLine, freshness('summit-works')))

  expect(await after.nextMessage()).toEqual(started)
})

/** The bead `theBead` describes, in harbour. */
const inHarbour = { ...theBead(), project: 'harbour' }

test('a bead not yet answered for leaves the watcher answering where another bead has been', async () => {
  const { use, watcher } = await aWatchedBead()
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  const { connection } = await watcher.next()

  expect((await use('watching')).text).toBe(
    [
      'The watcher is answering.',
      `- ${watched}: ${asWatched}`,
      '- smt-4kd3p.20 in harbour: not heard of yet',
    ].join('\n'),
  )
  connection.write(said(inHarbour, freshness('harbour')))
  await answer
})

/** A session watching smt-4kd3p.20 in summit-works and in harbour, with the
 * watcher answering each. */
const twoWatchedBeads = async (place: Place) => {
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  for (const line of [theBead(), inHarbour]) {
    const answer = use('watch', { id: 'smt-4kd3p.20', project: line.project })
    ;(await watcher.next()).connection.write(said(line, freshness(line.project)))
    await answer
  }
  return { use, watcher }
}

/** What the session is told when the watcher at `place` cannot watch either
 * of the beads `twoWatchedBeads` watches, and why. */
const watcherDown = ({ at }: Place, why: string) => ({
  content: [
    `The watcher at ${at} is down: ${why}.`,
    'These beads are not watched until it is back:',
    '- smt-4kd3p.20 in summit-works',
    '- smt-4kd3p.20 in harbour',
    ...keptTrying,
  ].join('\n'),
  meta: { watcher: 'down' },
})

/** What the session is told once the watcher is back and nothing changed
 * while it was away. */
const answeringAgain = {
  content: [
    'The watcher is answering again.',
    'A comment made while it was down arrives as a count, without its text.',
  ].join('\n'),
  meta: { watcher: 'answering' },
}

/** Answer each bead `twoWatchedBeads` watches on every connection that asks
 * for it once `told` settles, and keep each answered connection alive. Each
 * connection that arrives before then is hung up on. Settles once both
 * projects are answered, with the latest open connection to answer each,
 * since one taken from before the session was told may be about to close. */
const answerOnceTold = async (
  watcher: Awaited<ReturnType<typeof aWatcherAt>>,
  told: Promise<unknown> = Promise.resolve(),
) => {
  let isTold = false
  told.then(() => {
    isTold = true
  })
  const answered = new Map<string, Connection['connection']>()
  const kept = new WeakSet<Connection['connection']>()
  const { promise: bothAnswered, resolve } = Promise.withResolvers<void>()
  const answerEach = async () => {
    for (;;) {
      const { connection, asked } = await watcher.next()
      if (!isTold || connection.destroyed) {
        connection.end()
        continue
      }
      if (!kept.has(connection)) {
        kept.add(connection)
        const alive = setInterval(() => connection.write(said({ line: 'alive' })), 25)
        connection.on('close', () => {
          clearInterval(alive)
          for (const [project, answering] of answered) {
            if (answering === connection) answered.delete(project)
          }
        })
      }
      for (const line of [theBead(), inHarbour]) {
        if (!asked.includes(`watch ${line.project} `)) continue
        connection.write(said(line, freshness(line.project)))
        answered.set(line.project, connection)
      }
      if (answered.size === 2) resolve()
    }
  }
  void answerEach()
  await bothAnswered
  return answered
}

test('a watcher restarting inside the minute sends nothing', async () => {
  const { use, watcher, connection } = await aWatchedBead()

  connection.end()
  const again = await watcher.next()
  again.connection.write(said(theBead(), freshness('summit-works')))
  await Bun.sleep(Duration.toMillis(timing.quietFor) * 2)
  again.connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a watcher down again soon after a restart is given a minute of its own', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const quietFor = Duration.seconds(1)
  const use = await aServer(place, ['summit-works'], { ...timing, quietFor })
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  await answer

  connection.end()
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  while (!(await use('watching')).text?.includes('answering')) await Bun.sleep(5)
  await Bun.sleep(Duration.toMillis(quietFor) * 0.6)
  const stopped = performance.now()
  watcher.stop()
  const down = await use.nextMessage()

  expect(performance.now() - stopped).toBeGreaterThanOrEqual(Duration.toMillis(quietFor))
  expect(down.meta).toEqual({ watcher: 'down' })
})

test('a watcher that answers only for the project and goes down again past the minute is told of at once', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const quietFor = Duration.seconds(1)
  const use = await aServer(place, ['summit-works'], { ...timing, quietFor })
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  await answer

  connection.end()
  const again = (await watcher.next()).connection
  again.write(said(freshness('summit-works')))
  await Bun.sleep(Duration.toMillis(quietFor) * 1.2)
  const stopped = performance.now()
  again.end()
  const down = await use.nextMessage()

  expect(down.meta).toEqual({ watcher: 'down' })
  expect(performance.now() - stopped).toBeLessThan(Duration.toMillis(quietFor) * 0.5)
})

test('a watcher down for a minute wakes the session once, naming the beads it cannot watch', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)

  watcher.stop()
  const down = await use.nextMessage()
  await Bun.sleep(Duration.toMillis(timing.quietFor) * 2)
  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  for (const line of [theBead(), inHarbour]) connection.write(said(line, freshness(line.project)))

  expect(down).toEqual(watcherDown(place, 'nothing there took the connection'))
  expect((await use.nextMessage()).meta).toEqual({ watcher: 'answering' })
})

test('a running watcher that hangs up on every connection for a minute wakes the session, and again once it answers', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)

  watcher.hangUp()
  const down = use.nextMessage()
  const answered = await answerOnceTold(watcher, down)

  expect(await down).toEqual(watcherDown(place, 'it closed the connection'))
  expect(await use.nextMessage()).toEqual(answeringAgain)
  answered.get('summit-works')?.write(said(startedLine, freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(started)
})

test("a running watcher whose socket's name goes for a minute wakes the session, and again once the name is back", async () => {
  const place = aPlace()
  const at = place.at as string
  const { use, watcher } = await twoWatchedBeads(place)

  renameSync(at, `${at}.away`)
  watcher.hangUp()
  const down = await use.nextMessage()
  renameSync(`${at}.away`, at)
  const answered = await answerOnceTold(watcher)

  expect(down).toEqual(watcherDown(place, 'nothing there took the connection'))
  expect(await use.nextMessage()).toEqual(answeringAgain)
  answered.get('summit-works')?.write(said(startedLine, freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(started)
})

test('a running watcher that takes connections and never answers them wakes the session, and again once it answers', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const wedgesSoon = { ...timing, wedgedAfter: Duration.millis(500) }
  const use = await aServer(place, ['summit-works', 'harbour'], wedgesSoon)
  const alive: ReturnType<typeof setInterval>[] = []
  for (const line of [theBead(), inHarbour]) {
    const answer = use('watch', { id: 'smt-4kd3p.20', project: line.project })
    const { connection } = await watcher.next()
    const interval = setInterval(() => connection.write(said({ line: 'alive' })), 25)
    cleanUp.push(() => clearInterval(interval))
    alive.push(interval)
    connection.write(said(line, freshness(line.project)))
    await answer
  }

  for (const interval of alive) clearInterval(interval)
  const down = await use.nextMessage()
  const answered = await answerOnceTold(watcher)

  expect(down).toEqual(watcherDown(place, 'it stopped sending lines'))
  expect(await use.nextMessage()).toEqual(answeringAgain)
  answered.get('summit-works')?.write(said(startedLine, freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(started)
})

/** What the session is told when the watcher at `place` cannot watch
 * smt-4kd3p.20 in summit-works, and why. */
const oneBeadDown = ({ at }: Place, why: string, ending = keptTrying) => ({
  content: [
    `The watcher at ${at} is down: ${why}.`,
    'These beads are not watched until it is back:',
    `- ${watched}`,
    ...ending,
  ].join('\n'),
  meta: { watcher: 'down' },
})

/** A bdi config naming the socket `at` and summit-works. */
const naming = (at: string) =>
  `[watcher]\nsocket = ${JSON.stringify(at)}\n\n[[projects]]\nname = "summit-works"\n`

/** A session reading a config that names the watcher at `place`, watching
 * smt-4kd3p.20 in summit-works there. */
const aBeadWatchedThroughConfig = async (place: Place, timed: Timing = timing) => {
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServerReading(place, naming(place.at as string), timed)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  await answer
  return { use, watcher }
}

/** Hang up on each connection `watcher` takes until `told` settles, and give
 * back the first connection after it. */
const hangUpUntil = async (
  watcher: Awaited<ReturnType<typeof aWatcherAt>>,
  told: Promise<unknown>,
) => {
  let isTold = false
  told.then(() => {
    isTold = true
  })
  for (;;) {
    const { connection } = await watcher.next()
    if (isTold && !connection.destroyed) return connection
    connection.end()
  }
}

test('a bead told of as down at one socket is told of again once a config edit has it dial another', async () => {
  const first = aPlace()
  const second = aPlace()
  const { use, watcher } = await aBeadWatchedThroughConfig(first)

  watcher.stop()
  expect(await use.nextMessage()).toEqual(oneBeadDown(first, 'nothing there took the connection'))
  writeFileSync(use.config, naming(second.at as string))
  expect(await use.nextMessage()).toEqual(oneBeadDown(second, 'nothing there took the connection'))
  const back = await aWatcherAt(second.at as string)
  ;(await back.next()).connection.write(said(theBead(), freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(answeringAgain)
})

test('a bead told of as down is told of again once the watcher lets it down another way', async () => {
  const place = aPlace()
  const { use, watcher } = await aWatchedBead(place)

  watcher.stop()
  expect(await use.nextMessage()).toEqual(oneBeadDown(place, 'nothing there took the connection'))
  const told = use.nextMessage()
  const answering = hangUpUntil(await aWatcherAt(place.at as string), told)
  expect(await told).toEqual(oneBeadDown(place, 'it closed the connection'))
  ;(await answering).write(said(theBead(), freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(answeringAgain)
})

test('a bead told of as down is told that the watcher now speaks another protocol once it has for a minute', async () => {
  const place = aPlace()
  const quietFor = Duration.seconds(1)
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place, ['summit-works'], { ...timing, quietFor })
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  await answer

  watcher.stop()
  expect(await use.nextMessage()).toEqual(oneBeadDown(place, 'nothing there took the connection'))
  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  const spoken = performance.now()
  connection.write(said(theBead(), { ...freshness('summit-works'), protocol: 2 }))

  expect(await use.nextMessage()).toEqual(
    oneBeadDown(
      place,
      'it speaks a protocol this plugin does not know, so the plugin and the watcher need releases that speak the same one',
      tellTheUser,
    ),
  )
  expect(performance.now() - spoken).toBeGreaterThanOrEqual(Duration.toMillis(quietFor))
})

test('a reason is told once it has held for a minute, whatever came before it', async () => {
  const place = aPlace()
  const quietFor = Duration.seconds(1)
  const { use, watcher } = await aBeadWatchedThroughConfig(place, { ...timing, quietFor })

  watcher.stop()
  expect(await use.nextMessage()).toEqual(oneBeadDown(place, 'nothing there took the connection'))
  const told = use.nextMessage()
  const answering = hangUpUntil(await aWatcherAt(place.at as string), told)
  await Bun.sleep(Duration.toMillis(quietFor) * 0.7)
  writeFileSync(use.config, notToml)
  await Bun.sleep(Duration.toMillis(quietFor) * 0.6)
  writeFileSync(use.config, naming(place.at as string))

  expect(await told).toEqual(oneBeadDown(place, 'it closed the connection'))
  ;(await answering).write(said(theBead(), freshness('summit-works')))
  expect(await use.nextMessage()).toEqual(answeringAgain)
})

test('a bead let down one way after another is told of once the outage has lasted a minute', async () => {
  const place = aPlace()
  const quietFor = Duration.seconds(1)
  const { use, watcher } = await aBeadWatchedThroughConfig(place, { ...timing, quietFor })

  watcher.stop()
  const stopped = performance.now()
  let readable = true
  const flipping = setInterval(() => {
    readable = !readable
    writeFileSync(use.config, readable ? naming(place.at as string) : notToml)
  }, Duration.toMillis(quietFor) * 0.3)
  cleanUp.push(() => clearInterval(flipping))
  const told = await Promise.race([
    use.nextMessage(),
    Bun.sleep(Duration.toMillis(quietFor) * 3).then(() => undefined),
  ])

  expect(told?.meta).toEqual({ watcher: 'down' })
  expect(performance.now() - stopped).toBeLessThan(Duration.toMillis(quietFor) * 1.5)
})

test('a config that cannot be read for a moment while a bead is down tells the session nothing more', async () => {
  const place = aPlace()
  const { use, watcher } = await aBeadWatchedThroughConfig(place)

  watcher.stop()
  expect(await use.nextMessage()).toEqual(oneBeadDown(place, 'nothing there took the connection'))
  writeFileSync(use.config, notToml)
  await Bun.sleep(Duration.toMillis(timing.longestPause) * 3)
  writeFileSync(use.config, naming(place.at as string))
  await Bun.sleep(Duration.toMillis(timing.quietFor) * 2)
  const back = await aWatcherAt(place.at as string)
  ;(await back.next()).connection.write(said(theBead(), freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(answeringAgain)
})

test('a watcher back after an outage that refuses a watch tells the session so before it says it is back', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)
  watcher.stop()
  await use.nextMessage()

  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  connection.write(said(inHarbour, freshness('harbour'), refusedUnknownProject))

  expect((await use.nextMessage()).meta).toEqual({
    project: 'summit-works',
    id: 'smt-4kd3p.20',
    watch: 'refused',
  })
  expect((await use.nextMessage()).meta).toEqual({ watcher: 'answering' })
})

test('a watcher back after an outage wakes the session once, with what changed meanwhile', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)
  watcher.stop()
  await use.nextMessage()

  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  for (const line of [inHarbour, startedLine]) connection.write(said(line, freshness(line.project)))
  const answering = await use.nextMessage()
  connection.write(said(theBead(), freshness('summit-works')))

  expect(answering).toEqual({
    content: [
      'The watcher is answering again.',
      started.content,
      'A comment made while it was down arrives as a count, without its text.',
    ].join('\n'),
    meta: { watcher: 'answering' },
  })
  expect((await use.nextMessage()).content).toBe(
    `${heading}\n- Its status went from in_progress to blocked.`,
  )
})

test('a watcher speaking a protocol the plugin does not know is told once it has for a minute', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place, ['summit-works'], timing)
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  await answer

  const spoken = performance.now()
  connection.write(said(startedLine, { ...freshness('summit-works'), protocol: 2 }))

  expect(await use.nextMessage()).toEqual({
    content: [
      `The watcher at ${place.at} is down: it speaks a protocol this plugin does not know, so the plugin and the watcher need releases that speak the same one.`,
      'These beads are not watched until it is back:',
      '- smt-4kd3p.20 in summit-works',
      ...tellTheUser,
    ].join('\n'),
    meta: { watcher: 'down' },
  })
  expect(performance.now() - spoken).toBeGreaterThanOrEqual(Duration.toMillis(timing.quietFor))
})

test('a watch that takes longer to keep than the watcher has to come back is told the watcher is down once it is kept', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const quietFor = Duration.toMillis(timing.quietFor)
  const slowly = Layer.effect(
    FileSystem.FileSystem,
    Effect.map(FileSystem.FileSystem, (fs) => ({
      ...fs,
      writeFileString: (path: string, data: string) =>
        fs.writeFileString(path, data).pipe(Effect.delay(Duration.millis(quietFor * 2))),
    })),
  ).pipe(Layer.provide(NodeFileSystem.layer))
  const { watches } = await someWatches(place.directory, place.at, ['summit-works'], timing, slowly)
  await Effect.runPromise(watches.learn(session))
  const speakingAnother = async () => {
    for (;;) {
      const { connection } = await watcher.next()
      connection.write(said(theBead(), { ...freshness('summit-works'), protocol: 2 }))
    }
  }
  speakingAnother()

  await Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  const told = await Promise.race([
    nextNews(watches),
    Bun.sleep(quietFor * 3).then(() => undefined),
  ])

  expect(told?.content).toContain('it speaks a protocol this plugin does not know')
})

test('a line without a field its kind carries is a watcher speaking another protocol', async () => {
  const { row, ...noRow } = startedLine
  const { status: _, ...noStatus } = row
  const { comment: __, ...noComment } = commented('Mira Vance', 'Ship it.').event
  for (const malformed of [
    noRow,
    { ...startedLine, row: noStatus },
    { ...commented('Mira Vance', 'Ship it.'), event: noComment },
    { line: 'gone', project: 'summit-works' },
    { ...freshness('summit-works'), tracker: { unreachable: 'auth' } },
  ]) {
    const place = aPlace()
    const watcher = await aWatcherAt(place.at as string)
    const use = await aServer(place, ['summit-works'], timing)
    const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
    const { connection } = await watcher.next()
    connection.write(said(theBead(), freshness('summit-works')))
    await answer

    connection.write(said(malformed, freshness('summit-works')))

    expect((await use.nextMessage()).content).toStartWith(
      `The watcher at ${place.at} is down: it speaks a protocol this plugin does not know`,
    )
    await use.exit()
  }
})

test('a comment count that is not a whole number of comments is a watcher speaking another protocol', async () => {
  for (const comment_count of [-3, 2.5]) {
    const place = aPlace()
    const watcher = await aWatcherAt(place.at as string)
    const use = await aServer(place, ['summit-works'], timing)
    const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
    const { connection } = await watcher.next()
    connection.write(said(theBead(), freshness('summit-works')))
    await answer

    connection.write(said(theBead({ row: { comment_count } }), freshness('summit-works')))

    expect((await use.nextMessage()).content).toStartWith(
      `The watcher at ${place.at} is down: it speaks a protocol this plugin does not know`,
    )
    await use.exit()
  }
})

test('a line of a kind the plugin does not read changes nothing', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said({ line: 'greeting', from: 'a newer watcher' }, freshness('summit-works')))
  connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

const unreachable = {
  ...freshness('summit-works'),
  tracker: { unreachable: { reason: 'auth' } },
}

test('a tracker the watcher cannot reach for a minute wakes the session, and again when it can', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(unreachable))
  const lost = await use.nextMessage()
  connection.write(said(unreachable))
  connection.write(said(theBead(), freshness('summit-works')))
  const found = await use.nextMessage()
  connection.write(said(startedLine, freshness('summit-works')))

  expect(lost).toEqual({
    content: [
      'The watcher cannot reach the tracker of summit-works: auth.',
      'These beads keep their last known status until it can:',
      '- smt-4kd3p.20 in summit-works',
      ...trackerKeptTrying,
    ].join('\n'),
    meta: { project: 'summit-works', tracker: 'unreachable' },
  })
  expect(found).toEqual({
    content: 'The watcher reaches the tracker of summit-works again.',
    meta: { project: 'summit-works', tracker: 'ok' },
  })
  expect(await use.nextMessage()).toEqual(started)
})

const unreachableAs = (why: Record<string, string>) => ({
  ...freshness('summit-works'),
  tracker: { unreachable: { command: '--readonly list --json', ...why } },
})

/** The notice for a tracker summit-works could not be read, told `reason`
 * and then `bd`. */
const toldUnreachable = (reason: string, bd: string) => ({
  content: [
    `The watcher cannot reach the tracker of summit-works: ${reason}.`,
    bd,
    'These beads keep their last known status until it can:',
    '- smt-4kd3p.20 in summit-works',
    ...trackerKeptTrying,
  ].join('\n'),
  meta: { project: 'summit-works', tracker: 'unreachable' },
})

const unplaced = unreachableAs({
  reason: 'unavailable',
  said: 'Error: the ledger is sealed\n(asked with <redacted>)',
})

const toldUnplaced = toldUnreachable(
  'unavailable',
  'bd was run as "bd --readonly list --json", and said "Error: the ledger is sealed\\n(asked with <redacted>)".',
)

test('a tracker bd fails for a reason bdi cannot place says which command failed and what bd said', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(unplaced))

  expect(await use.nextMessage()).toEqual(toldUnplaced)
})

test('a tracker bd could not reach says which command failed', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(unreachableAs({ reason: 'unavailable' })))

  expect(await use.nextMessage()).toEqual(
    toldUnreachable('unavailable', 'bd was run as "bd --readonly list --json".'),
  )
})

test('a bd the system would not start says which command it was and the system’s error', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(
    said(
      unreachableAs({
        reason: 'installed-unstartable',
        error: 'Too many open files (os error 24)',
      }),
    ),
  )

  expect(await use.nextMessage()).toEqual(
    toldUnreachable(
      'installed-unstartable',
      'bd was run as "bd --readonly list --json", and the system would not start it: "Too many open files (os error 24)".',
    ),
  )
})

test('a tracker whose failure changes before the minute is up is told as it last failed', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(unreachable))
  connection.write(said(unplaced))

  expect(await use.nextMessage()).toEqual(toldUnplaced)
})

test('a watch restored from disk is the same as the bead heard from the watcher, and is not kept again', async () => {
  const place = aPlace()
  const told = {
    comments: 0,
    ready: false,
    status: 'blocked',
    title: theBead().row.title,
    is: 'bead',
  }
  const file = aKeptFile(
    place,
    JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20', told }]),
  )
  const { ino } = statSync(file)
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  await use('watching')
  const { connection } = await watcher.next()

  connection.write(said(theBead(), freshness('summit-works')))
  connection.write(said(unreachable))
  await use.nextMessage()

  expect(statSync(file).ino).toBe(ino)
})

test('a tracker unreachable for less than a minute sends nothing', async () => {
  const { use, connection } = await aWatchedBead()

  connection.write(said(unreachable))
  connection.write(said(theBead(), freshness('summit-works')))
  await Bun.sleep(Duration.toMillis(timing.quietFor) * 2)
  connection.write(said(startedLine, freshness('summit-works')))

  expect(await use.nextMessage()).toEqual(started)
})

test('a bead back before the others is told of as it stands once they are all back', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)
  watcher.stop()
  await use.nextMessage()

  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  connection.write(said(startedLine, freshness('summit-works')))
  connection.write(said(theBead(), freshness('summit-works')))
  await Bun.sleep(50)
  connection.write(said(inHarbour, freshness('harbour')))
  const answering = await use.nextMessage()
  connection.write(said(startedLine, freshness('summit-works')))

  expect(answering.content).toBe(
    [
      'The watcher is answering again.',
      'A comment made while it was down arrives as a count, without its text.',
    ].join('\n'),
  )
  expect(await use.nextMessage()).toEqual(started)
})

test('a tracker still unreachable when a bead in it is watched again wakes the session in a minute', async () => {
  const { use, watcher, connection } = await aWatchedBead()
  connection.write(said(unreachable))
  await Bun.sleep(50)
  await use('unwatch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  await Bun.sleep(Duration.toMillis(timing.quietFor) * 2)

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const again = await watcher.next()
  again.connection.write(said(unreachable))
  await answer

  expect((await use.nextMessage()).meta).toEqual({
    project: 'summit-works',
    tracker: 'unreachable',
  })
})

test('a bead back early that goes down again is waited for too', async () => {
  const place = aPlace()
  const { use, watcher } = await twoWatchedBeads(place)
  watcher.stop()
  await use.nextMessage()

  const back = await aWatcherAt(place.at as string)
  const first = await back.next()
  first.connection.write(said(theBead(), freshness('summit-works')))
  await Bun.sleep(50)
  first.connection.end()
  const { connection } = await back.next()
  connection.write(said(inHarbour, freshness('harbour')))
  await Bun.sleep(50)
  connection.write(said(startedLine, freshness('summit-works')))

  expect((await use.nextMessage()).content).toBe(
    [
      'The watcher is answering again.',
      started.content,
      'A comment made while it was down arrives as a count, without its text.',
    ].join('\n'),
  )
})

test('a tracker outage the session was told of goes with its last watch', async () => {
  const { use, watcher, connection } = await aWatchedBead()
  connection.write(said(unreachable))
  await use.nextMessage()
  await use('unwatch', { id: 'smt-4kd3p.20', project: 'summit-works' })

  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  ;(await watcher.next()).connection.write(said(unreachable))
  await answer

  expect((await use.nextMessage()).meta).toEqual({
    project: 'summit-works',
    tracker: 'unreachable',
  })
})

test('a tracker unreachable for a minute before its watch is kept wakes the session once it is', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  /** The minute starts on the watch's first answer, before the write that
   * keeps the watch, so a write that first waits a minute ends after it. */
  const writtenAfterAMinute = Layer.effect(
    FileSystem.FileSystem,
    Effect.map(FileSystem.FileSystem, (fs) => ({
      ...fs,
      writeFileString: (path: string, data: string) =>
        Effect.sleep(timing.quietFor).pipe(Effect.andThen(fs.writeFileString(path, data))),
    })),
  ).pipe(Layer.provide(NodeFileSystem.layer))
  const { watches } = await someWatches(
    place.directory,
    place.at,
    ['summit-works'],
    timing,
    writtenAfterAMinute,
  )
  await Effect.runPromise(watches.learn(session))
  const answer = Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  ;(await watcher.next()).connection.write(said(unreachable))
  await answer

  expect((await nextNews(watches))?.block).toMatchObject({ is: 'tracker', tracker: 'unreachable' })
})

test('an unwatched bead takes its minute with it', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const quietFor = Duration.seconds(1)
  const use = await aServer(place, ['summit-works', 'harbour'], { ...timing, quietFor })
  const answer = use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  await answer

  watcher.stop()
  await Bun.sleep(Duration.toMillis(quietFor) * 0.6)
  await use('unwatch', { id: 'smt-4kd3p.20', project: 'summit-works' })
  const watched = performance.now()
  await use('watch', { id: 'smt-4kd3p.20', project: 'harbour' })
  const down = await use.nextMessage()

  expect(performance.now() - watched).toBeGreaterThanOrEqual(Duration.toMillis(quietFor))
  expect(down.meta).toEqual({ watcher: 'down' })
})

/** The next message for the session, taken as a session that was never sent it
 * would: its `told` is not run. */
const nextNews = async (watches: Awaited<ReturnType<typeof someWatches>>['watches']) => {
  const [news] = await Effect.runPromise(Stream.runCollect(Stream.take(watches.news, 1)))
  return news
}

/** A session with no server to send to, watching smt-4kd3p.20 in summit-works. */
const aSessionWatchingBead = async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const { watches } = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(watches.learn(session))
  const answer = Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  const { connection } = await watcher.next()
  connection.write(said(theBead(), freshness('summit-works')))
  await answer
  return { place, watches, watcher, connection }
}

test('a watcher outage the session could not be told of is not told as over', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()

  watcher.stop()
  const lost = await nextNews(watches)
  expect(lost?.block).toEqual({ is: 'watcher', watcher: 'down' })
  await Effect.runPromise(lost?.unsent ?? Effect.void)
  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  connection.write(said(theBead(), freshness('summit-works')))
  connection.write(said(startedLine, freshness('summit-works')))

  expect((await nextNews(watches))?.block).toMatchObject({ is: 'bead', status: 'in_progress' })
})

test('a watcher outage the session could not be sent is told again with the next', async () => {
  const { watches, watcher } = await aSessionWatchingBead()

  watcher.stop()
  const lost = await nextNews(watches)
  await Effect.runPromise(lost?.unsent ?? Effect.void)
  await Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('harbour')))

  expect((await nextNews(watches))?.content).toContain('- smt-4kd3p.20 in summit-works')
})

/** In a session `aSessionWatchingBead` made, take the watcher down, and once
 * the session has heard so, have it hang up instead. Gives back the two
 * messages, and the first connection after the second. */
const downOneWayThenAnother = async (
  { place, watches, watcher }: Awaited<ReturnType<typeof aSessionWatchingBead>>,
  refusedReaches: boolean,
) => {
  watcher.stop()
  const refused = await nextNews(watches)
  await run(refusedReaches ? refused?.told : refused?.unsent)
  const told = nextNews(watches)
  const answering = hangUpUntil(await aWatcherAt(place.at as string), told)
  const closed = await told
  expect(refused?.content).toContain('nothing there took the connection')
  expect(closed?.content).toContain('it closed the connection')
  return { closed, answering: await answering }
}

/** Run each of `steps`, as the server does once it has sent a message or
 * could not send it. */
const run = (...steps: (Effect.Effect<void> | undefined)[]) =>
  Effect.runPromise(Effect.forEach(steps, (step) => step ?? Effect.void, { discard: true }))

test('a bead whose answer speaks another protocol on every connection is told of, though its project answers first each time', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const { watches } = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(watches.learn(session))
  void Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  const answerEachConnection = async () => {
    for (;;) {
      ;(await watcher.nextEveryProject()).connection.write(said(freshness('summit-works')))
      ;(await watcher.next()).connection.write(
        said(theBead({ row: { comment_count: 2.5 } }), freshness('summit-works')),
      )
    }
  }
  void answerEachConnection()

  const told = await Promise.race([
    nextNews(watches),
    Bun.sleep(Duration.toMillis(timing.quietFor) * 5).then(() => undefined),
  ])

  expect(told?.content).toStartWith(
    `The watcher at ${place.at} is down: it speaks a protocol this plugin does not know`,
  )
})

test('a session told the watcher is down is told it is back once the watcher answers for a quiet project that has not yet answered for its bead', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  watcher.stop()
  const refused = await nextNews(watches)
  await run(refused?.told)
  const back = await aWatcherAt(place.at as string)

  ;(await back.next()).connection.write(said(freshness('summit-works')))
  const told = await Promise.race([
    nextNews(watches),
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => undefined),
  ])

  expect(told?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('a new reason for an outage the session could not be sent leaves it told of the outage', async () => {
  const session = await aSessionWatchingBead()
  const { closed, answering } = await downOneWayThenAnother(session, true)

  await run(closed?.unsent)
  answering.write(said(theBead(), freshness('summit-works')))

  expect((await nextNews(session.watches))?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('a message the session could not be sent leaves it to be told of the reason that followed', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()

  watcher.stop()
  const refused = await nextNews(watches)
  const told = nextNews(watches)
  const answering = hangUpUntil(await aWatcherAt(place.at as string), told)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)
  await run(refused?.unsent)
  const closed = await Promise.race([
    told,
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => undefined),
  ])

  expect(closed?.content).toContain('it closed the connection')
  await run(closed?.told)
  ;(await answering).write(said(theBead(), freshness('summit-works')))
  expect((await nextNews(watches))?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('an older reason for an outage the session could not be sent does not undo a newer one', async () => {
  const session = await aSessionWatchingBead()
  const { closed, answering } = await downOneWayThenAnother(session, false)

  await run(closed?.told)
  answering.write(said(theBead(), freshness('summit-works')))

  expect((await nextNews(session.watches))?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('an outage none of whose reasons the session could be sent is not told as over', async () => {
  const session = await aSessionWatchingBead()
  const { closed, answering } = await downOneWayThenAnother(session, false)

  await run(closed?.unsent)
  answering.write(said(theBead(), freshness('summit-works')))
  answering.write(said(startedLine, freshness('summit-works')))

  expect((await nextNews(session.watches))?.block).toMatchObject({
    is: 'bead',
    status: 'in_progress',
  })
})

/** A session told the watcher is down by a message still on its way when the
 * watcher answers again with `lines`, or with the bead as it was where it
 * gives none, with the watcher that answers, the connection it answers on and
 * the session's next message. */
const backWhileDownIsOnItsWay = async (...lines: object[]) => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  watcher.stop()
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  const { connection } = await back.next()
  connection.write(said(...(lines.length > 0 ? lines : [theBead()]), journalled))
  const next = nextNews(watches)
  const early = await Promise.race([
    next,
    Bun.sleep(Duration.toMillis(timing.quietFor) / 3).then(() => 'nothing yet'),
  ])
  expect(early).toBe('nothing yet')
  return { watches, refused, back, connection, next }
}

test('the watcher answering again while a message saying it is down is on its way is told once that message reaches the session', async () => {
  const { refused, next } = await backWhileDownIsOnItsWay()

  await run(refused?.told)

  expect((await next)?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('the watcher answering again while the only message saying it is down is on its way is not told once that message is lost', async () => {
  const { refused, connection, next } = await backWhileDownIsOnItsWay()

  await run(refused?.unsent)
  connection.write(said(startedLine, freshness('summit-works')))

  expect((await next)?.block).toMatchObject({ is: 'bead', status: 'in_progress' })
})

test('a bead that changes while the only message saying the watcher is down is on its way is told of once that message is lost', async () => {
  const { refused, next } = await backWhileDownIsOnItsWay(startedLine)

  await run(refused?.unsent)

  expect((await next)?.block).toMatchObject({ is: 'bead', status: 'in_progress' })
})

test('a bead that changes while a message saying the watcher is down is on its way, then goes down again before that message is lost, is told of the change', async () => {
  const { watches, refused, back, next } = await backWhileDownIsOnItsWay(startedLine)

  back.stop()
  await until(async () => (await Effect.runPromise(watches.watching)).text.includes('is down'))
  await run(refused?.unsent)

  expect((await next)?.block).toMatchObject({ is: 'bead', status: 'in_progress' })
})

test('a comment heard while a message saying the watcher is down is on its way is told with its text once the watcher is told back', async () => {
  const { refused, next } = await backWhileDownIsOnItsWay(
    commented('Mira Vance', 'Ship it.'),
    theBead({ row: { comment_count: 1 } }),
  )

  await run(refused?.told)

  expect((await next)?.content).toContain(`${heading}\n- "Mira Vance" commented: "Ship it."\n`)
})

test('a comment that changes nothing else, heard while the only message saying the watcher is down is on its way, is told with its text once that message is lost', async () => {
  const { refused, next } = await backWhileDownIsOnItsWay(commented('Mira Vance', 'Ship it.'))

  await run(refused?.unsent)
  const told = await Promise.race([
    next,
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => undefined),
  ])

  expect(told?.content).toBe(`${heading}\n- "Mira Vance" commented: "Ship it."`)
})

test('a comment heard while a message saying the watcher is down is on its way is told with its text even where the bead then goes from its tracker', async () => {
  const { watches, refused, connection, next } = await backWhileDownIsOnItsWay(
    commented('Mira Vance', 'Ship it.'),
  )

  connection.write(said(gone('summit-works'), journalled))
  await until(async () => (await Effect.runPromise(watches.watching)).text.includes('gone'))
  await run(refused?.told)

  expect((await next)?.content).toContain(
    `- It has gone from its tracker.\n- "Mira Vance" commented: "Ship it."\n`,
  )
})

test('a comment counted before the watcher went down, whose text arrives while news is held back, leaves a comment counted since told', async () => {
  const { place, watches, watcher, connection } = await aSessionWatchingBead()
  connection.write(said(theBead({ row: { comment_count: 1 } }), freshness('summit-works')))
  await run((await nextNews(watches))?.told)
  watcher.stop()
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  ;(await back.next()).connection.write(
    said(
      commented('Mira Vance', 'Ship it.'),
      theBead({ row: { comment_count: 1 } }),
      journalled,
      theBead({ row: { comment_count: 2 } }),
      journalled,
    ),
  )
  const next = nextNews(watches)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)

  await run(refused?.told)

  expect((await next)?.content).toContain(
    `${heading}\n- "Mira Vance" commented: "Ship it."\n- 1 more comment arrived. Read it with bd.\n`,
  )
})

test('a comment counted while news is held back, whose text arrives after, is told by its text alone', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  watcher.stop()
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  ;(await back.next()).connection.write(
    said(
      theBead({ row: { comment_count: 1 } }),
      { ...freshness('summit-works'), events: { unreadable: 'timeout' } },
      commented('Mira Vance', 'Ship it.'),
      journalled,
    ),
  )
  const next = nextNews(watches)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)

  await run(refused?.told)
  const told = (await next)?.content ?? ''

  expect(told).toContain(`${heading}\n- "Mira Vance" commented: "Ship it."\n`)
  expect(told).not.toContain('arrived')
})

test('a bead first heard while a message saying the watcher is down is on its way is told what changed after', async () => {
  const place = aPlace()
  const { watches } = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(watches.learn(session))
  await Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  ;(await back.next()).connection.write(
    said(theBead(), freshness('summit-works'), startedLine, freshness('summit-works')),
  )
  const next = nextNews(watches)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)

  await run(refused?.told)

  expect((await next)?.content).toContain(
    `${heading}\n- Its status went from blocked to in_progress.`,
  )
})

test('a comment made while a bead held back went from its tracker and came back is counted', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  watcher.stop()
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  ;(await back.next()).connection.write(
    said(
      gone('summit-works'),
      freshness('summit-works'),
      theBead({ row: { comment_count: 1 } }),
      freshness('summit-works'),
    ),
  )
  const next = nextNews(watches)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)

  await run(refused?.told)

  expect((await next)?.content).toContain(`${heading}\n- 1 comment arrived. Read it with bd.`)
})

test('a bead first heard while the only message saying the watcher is down is on its way is kept as told once that message is lost', async () => {
  const place = aPlace()
  const first = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(first.watches.learn(session))
  await Effect.runPromise(first.watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  const refused = await nextNews(first.watches)
  const watcher = await aWatcherAt(place.at as string)
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)
  await run(refused?.unsent)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)
  await first.close()

  const second = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(second.watches.learn(session))
  ;(await watcher.next()).connection.write(said(startedLine, freshness('summit-works')))
  const told = await Promise.race([
    nextNews(second.watches),
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => undefined),
  ])

  expect(told?.content).toBe(started.content)
})

test('a bead held back through more comments than are kept is told how many earlier ones were dropped', async () => {
  const dropped = 3
  const comments = Array.from({ length: heldCommentsKept + dropped }, (_, comment) =>
    commented('Mira Vance', `Ship it, take ${comment}.`),
  )
  const { refused, next } = await backWhileDownIsOnItsWay(...comments)

  await run(refused?.told)
  const told = (await next)?.content ?? ''

  expect(told).toContain(
    `${heading}\n- ${dropped} earlier comments on smt-4kd3p.20 in summit-works were not kept. Read them with bd.\n- "Mira Vance" commented: "Ship it, take ${dropped}."\n`,
  )
  expect(told.split('\n').filter((line) => line.includes(' commented: '))).toHaveLength(
    heldCommentsKept,
  )
})

test('a bead unwatched while a message saying the watcher is down is on its way is not told of once that message is lost', async () => {
  const { watches, refused, next } = await backWhileDownIsOnItsWay(startedLine)

  await Effect.runPromise(watches.unwatch(anId('smt-4kd3p.20'), aProject('summit-works')))
  await run(refused?.unsent)
  const told = await Promise.race([
    next,
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => 'nothing'),
  ])

  expect(told).toBe('nothing')
})

/** A session holding a bead that closes and stops naming it while a message
 * saying the watcher is down is on its way, with that message, the session's
 * next message and the bead's connection hanging up. */
const heldBeadClosesWhileDownIsOnItsWay = async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const { watches } = await someWatches(place.directory, place.at, ['summit-works'], timing)
  await Effect.runPromise(watches.learn(session))
  const held = said(aRow('smt-4kd3p.20', holding), freshness('summit-works'))
  ;(await watcher.nextEveryProject()).connection.write(held)
  ;(await watcher.next()).connection.write(held)
  await until(async () => (await Effect.runPromise(watches.watching)).text.includes('in_progress'))

  watcher.stop()
  const refused = await nextNews(watches)
  const back = await aWatcherAt(place.at as string)
  const closedRow = said(
    aRow('smt-4kd3p.20', { ...letGo, status: 'closed' }),
    freshness('summit-works'),
  )
  ;(await back.nextEveryProject()).connection.write(closedRow)
  const { connection } = await back.next()
  const unwatched = back.nextUnwatch()
  connection.write(closedRow)
  const next = nextNews(watches)
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)
  return { refused, next, unwatched }
}

test('a bead the session holds that closes while a message saying the watcher is down is on its way is told of as the watcher answers again, then let go', async () => {
  const { refused, next, unwatched } = await heldBeadClosesWhileDownIsOnItsWay()

  await run(refused?.told)
  const told = await next

  expect(told?.block).toEqual({ is: 'watcher', watcher: 'answering' })
  expect(told?.content).toContain('Its status went from in_progress to closed.')
  expect((await unwatched).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a bead the session holds that closes while the only message saying the watcher is down is on its way is told of once that message is lost, then let go', async () => {
  const { refused, next, unwatched } = await heldBeadClosesWhileDownIsOnItsWay()

  await run(refused?.unsent)
  const told = await next

  expect(told?.block).toMatchObject({ is: 'bead', status: 'closed' })
  expect((await unwatched).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a reason that holds a minute while a message is on its way is told once that message reaches the session', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  const quietFor = Duration.toMillis(timing.quietFor)

  watcher.stop()
  const refused = await nextNews(watches)
  const aWhile = Bun.sleep(quietFor * 1.5)
  const answering = hangUpUntil(await aWatcherAt(place.at as string), aWhile)
  await aWhile
  await run(refused?.told)
  const told = await Promise.race([nextNews(watches), Bun.sleep(quietFor).then(() => undefined)])
  ;(await answering).end()

  expect(told?.content).toContain('it closed the connection')
})

test('a reason that returns while a message giving it is on its way is told once that message is lost', async () => {
  const { place, watches, watcher } = await aSessionWatchingBead()
  const quietFor = Duration.toMillis(timing.quietFor)

  watcher.stop()
  const refused = await nextNews(watches)
  expect(refused?.content).toContain('nothing there took the connection')
  const hangingUp = await aWatcherAt(place.at as string)
  const aMoment = Bun.sleep(quietFor / 3)
  hangUpUntil(hangingUp, aMoment)
  await aMoment
  hangingUp.stop()
  await Bun.sleep(quietFor * 1.5)
  await run(refused?.unsent)
  const told = await Promise.race([
    nextNews(watches),
    Bun.sleep(quietFor * 3).then(() => undefined),
  ])

  expect(told?.content).toContain('nothing there took the connection')
})

test('a bead whose every message was lost stops holding back the news that the watcher is back', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const { watches } = await someWatches(
    place.directory,
    place.at,
    ['summit-works', 'harbour'],
    timing,
  )
  await Effect.runPromise(watches.learn(session))
  const answer = Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('summit-works')))
  ;(await watcher.next()).connection.write(said(theBead(), freshness('summit-works')))
  await answer

  watcher.stop()
  await run((await nextNews(watches))?.told)
  await Effect.runPromise(watches.watch(anId('smt-4kd3p.20'), aProject('harbour')))
  const inHarbourDown = await nextNews(watches)
  expect(inHarbourDown?.content).toContain('- smt-4kd3p.20 in harbour')
  const back = await aWatcherAt(place.at as string)
  for (;;) {
    const { connection, asked } = await back.next()
    if (!asked.includes('summit-works')) continue
    connection.write(said(theBead(), freshness('summit-works')))
    break
  }
  await Bun.sleep(Duration.toMillis(timing.quietFor) / 3)
  await run(inHarbourDown?.unsent)
  const told = await Promise.race([
    nextNews(watches),
    Bun.sleep(Duration.toMillis(timing.quietFor) * 3).then(() => undefined),
  ])

  expect(told?.block).toEqual({ is: 'watcher', watcher: 'answering' })
})

test('a tracker outage the session could not be told of is not told as over', async () => {
  const { watches, connection } = await aSessionWatchingBead()

  connection.write(said(unreachable))
  const lost = await nextNews(watches)
  expect(lost?.block).toMatchObject({ is: 'tracker', tracker: 'unreachable' })
  await Effect.runPromise(lost?.unsent ?? Effect.void)
  connection.write(said(theBead(), freshness('summit-works')))
  connection.write(said(startedLine, freshness('summit-works')))

  expect((await nextNews(watches))?.block).toMatchObject({ is: 'bead', status: 'in_progress' })
})

/** A bead line for `id` in summit-works, open and not ready, with `row`'s
 * fields in place of its own. */
const aRow = (id: string, row: Record<string, unknown> = {}) => ({
  line: 'bead',
  project: 'summit-works',
  ready: false,
  blocked_by: [],
  bd: { ready: false, blocked_by: [] },
  row: { id, title: `the bead ${id}`, status: 'open', comment_count: 0, ...row },
})

/** The row of a bead the session holds, and of one it has let go. */
const holding = { status: 'in_progress', metadata: { agent_session: session } }
const letGo = { status: 'in_progress', metadata: {} }

/** Settles once `check` holds, failing the test where it never does. */
const until = async (check: () => unknown) => {
  for (let tries = 0; tries < 200; tries++) {
    if (await check()) return
    await Bun.sleep(10)
  }
  throw new Error('it never came to hold')
}

/** A session whose server has learned its id, and the connection on which
 * the watcher tells it of every project. */
const aSessionFollowingWork = async (place: Place = aPlace()) => {
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServer(place)
  await use('watching')
  const everyProject = await watcher.nextEveryProject()
  return { place, watcher, use, everyProject: everyProject.connection }
}

test('a bead naming the session is watched without the session asking, until the session lets it go', async () => {
  const { place, watcher, use, everyProject } = await aSessionFollowingWork()

  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  const { connection, asked } = await watcher.next()
  connection.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))

  expect(asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  await until(async () => (await use('watching')).text?.includes('in_progress'))
  expect((await use('watching')).text).toBe(
    `The watcher is answering.\n- ${watched}: "the bead smt-4kd3p.20", in_progress, not ready`,
  )
  await until(() => keptFile(place)[0]?.held === true)

  everyProject.write(said(aRow('smt-4kd3p.20', letGo), freshness('summit-works')))
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
  await until(() => kept(place).length === 0)
  expect(await use('watching')).toEqual({ text: 'This session watches no beads.', refused: false })
})

test('a bead naming the session under the key the bdi config gives is the one watched', async () => {
  const place = aPlace()
  const watcher = await aWatcherAt(place.at as string)
  const use = await aServerReading(
    place,
    `[watcher]\nsocket = ${JSON.stringify(place.at)}\n[[projects]]\nname = "summit-works"\n[join]\nagent_session_key = "seat_session"\n`,
  )
  await use('watching')
  const everyProject = await watcher.nextEveryProject()

  everyProject.connection.write(
    said(
      aRow('smt-4kd3p.13', holding),
      aRow('smt-4kd3p.20', { metadata: { seat_session: session } }),
      freshness('summit-works'),
    ),
  )

  expect((await watcher.next()).asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  await Bun.sleep(50)
  expect((await use('watching')).text).not.toContain('smt-4kd3p.13')
})

test("a session holding a step its pull request's gate waits on hears the review, CI and merge news", async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  const step = aRow('smt-4kd3p.21', holding)
  const gate = aRow('smt-4kd3p.22', {
    issue_type: 'gate',
    dependencies: [{ depends_on_id: 'smt-4kd3p.21', type: 'blocks' }],
  })
  const work = aRow('smt-4kd3p.20', {
    status: 'blocked',
    dependencies: [
      { depends_on_id: 'smt-4kd3p', type: 'parent-child' },
      { depends_on_id: 'smt-4kd3p.22', type: 'blocks' },
    ],
  })

  everyProject.write(said(step, gate, work, aRow('smt-4kd3p.23'), freshness('summit-works')))
  const connections = new Map<string, Connection['connection']>()
  for (let opened = 0; opened < 3; opened++) {
    const { connection, asked } = await watcher.next()
    connections.set(asked, connection)
  }
  const on = (id: string) =>
    connections.get(`watch summit-works ${id} ${session}\n`) as Connection['connection']
  on('smt-4kd3p.21').write(said(step, freshness('summit-works')))
  on('smt-4kd3p.22').write(said(gate, freshness('summit-works')))
  on('smt-4kd3p.20').write(said(work, freshness('summit-works')))
  await until(async () => !(await use('watching')).text?.includes('not heard of yet'))

  expect([...connections.keys()].sort()).toEqual(
    ['smt-4kd3p.20', 'smt-4kd3p.21', 'smt-4kd3p.22'].map(
      (id) => `watch summit-works ${id} ${session}\n`,
    ),
  )
  const reviewed = { ...commented('bdi gates', 'Pull request example/ark#7 was reviewed.') }
  on('smt-4kd3p.20').write(
    said(reviewed, { ...work, row: { ...work.row, comment_count: 1 } }, journalled),
  )
  expect((await use.nextMessage()).content).toBe(
    `${watched}, "the bead smt-4kd3p.20", has changed.\n- "bdi gates" commented: "Pull request example/ark#7 was reviewed."`,
  )
  on('smt-4kd3p.22').write(
    said(
      aRow('smt-4kd3p.22', { ...gate.row, status: 'closed', close_reason: 'merged' }),
      freshness('summit-works'),
    ),
  )
  expect((await use.nextMessage()).meta).toEqual({
    project: 'summit-works',
    id: 'smt-4kd3p.22',
    status: 'closed',
    ready: 'false',
  })
})

test('a bead the session holds that closes is told of, then let go', async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  ;(await watcher.next()).connection.write(said(freshness('summit-works')))
  await until(async () => (await use('watching')).text?.includes('in_progress'))

  const closedRow = aRow('smt-4kd3p.20', { ...holding, status: 'closed' })
  everyProject.write(said(closedRow, freshness('summit-works')))

  expect((await use.nextMessage()).content).toContain('Its status went from in_progress to closed.')
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a bead the session lets go of is told of its change of status, then let go', async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  ;(await watcher.next()).connection.write(said(freshness('summit-works')))
  await until(async () => (await use('watching')).text?.includes('in_progress'))

  const reopened = aRow('smt-4kd3p.20', { ...letGo, status: 'open' })
  const unwatched = watcher.nextUnwatch()
  everyProject.write(said(reopened, freshness('summit-works')))

  expect((await use.nextMessage()).content).toContain('Its status went from in_progress to open.')
  expect((await unwatched).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a bead the session asked to watch stays watched once it lets the bead go', async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  const { connection } = await watcher.next()
  connection.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))

  expect((await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })).refused).toBe(false)
  everyProject.write(said(aRow('smt-4kd3p.20', letGo), freshness('summit-works')))
  await Bun.sleep(50)

  expect((await use('watching')).text).toContain(watched)
})

test('unwatching a bead the session holds leaves it watched while the session holds it', async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  const { connection } = await watcher.next()
  connection.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  await use('watch', { id: 'smt-4kd3p.20', project: 'summit-works' })

  expect(await use('unwatch', { id: 'smt-4kd3p.20' })).toEqual({
    text: `${watched} stays watched while it is part of the work this session holds.`,
    refused: false,
  })
  everyProject.write(said(aRow('smt-4kd3p.20', letGo), freshness('summit-works')))
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a server started again lets go of a bead the session held and has since let go', async () => {
  const place = aPlace()
  const before = await aSessionFollowingWork(place)
  before.everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  ;(await before.watcher.next()).connection.write(
    said(aRow('smt-4kd3p.20', holding), freshness('summit-works')),
  )
  await until(() => keptFile(place)[0]?.told !== undefined)
  await before.use.exit()

  const after = await aServer(place)
  await after('watching')
  const restored = await before.watcher.next()
  const everyProject = await before.watcher.nextEveryProject()
  restored.connection.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  everyProject.connection.write(said(aRow('smt-4kd3p.20', letGo), freshness('summit-works')))

  expect((await before.watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
  await until(() => kept(place).length === 0)
})

test('a bead the session held that closed while the watcher was away is let go once it is back', async () => {
  const { watcher, use, everyProject } = await aSessionFollowingWork()
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  ;(await watcher.next()).connection.write(said(freshness('summit-works')))
  await until(async () => (await use('watching')).text?.includes('in_progress'))

  everyProject.destroy()
  const { connection } = await watcher.next()
  const closedRow = aRow('smt-4kd3p.20', { ...holding, status: 'closed' })
  connection.write(said(closedRow, freshness('summit-works')))

  expect((await use.nextMessage()).content).toContain('Its status went from in_progress to closed.')
  expect((await watcher.nextUnwatch()).asked).toBe('unwatch summit-works smt-4kd3p.20\n')
})

test('a session resumed into an id that asked to watch a bead it holds keeps watching once it lets the bead go', async () => {
  const place = aPlace()
  const { watcher, use, everyProject } = await aSessionFollowingWork(place)
  everyProject.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  const { connection } = await watcher.next()
  connection.write(said(aRow('smt-4kd3p.20', holding), freshness('summit-works')))
  await until(() => keptFile(place)[0]?.held === true)
  aKeptFile(place, JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20' }]), cleared)

  await use('watching', { session_id: cleared })
  const resumed = await watcher.nextEveryProject()
  resumed.connection.write(said(aRow('smt-4kd3p.20', letGo), freshness('summit-works')))
  await Bun.sleep(50)

  expect((await use('watching', { session_id: cleared })).text).toContain(watched)
  expect(keptFile(place, cleared)[0]?.held).toBeUndefined()
})
