import { afterAll, afterEach, beforeAll, expect, setDefaultTimeout, test } from 'bun:test'
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js'
import { InMemoryTransport } from '@modelcontextprotocol/sdk/inMemory.js'
import type { JSONRPCNotification } from '@modelcontextprotocol/sdk/types.js'
import { Effect } from 'effect'
import { buildServer, tellSession } from './server'
import {
  aPrivateDirectory,
  aWatcherAt,
  cleanUp,
  cleanUpAfterEach,
  said,
  someWatches,
} from './test-watcher'
import type { Block } from './watches'

const pluginRoot = new URL('..', import.meta.url).pathname
// Built from the source under test, beside rather than over the bundle the
// plugin carries, and named as a module since no package.json sits beside it.
const bundleDirectory = mkdtempSync(join(tmpdir(), 'beady-eye-bundle-'))
const bundle = join(bundleDirectory, 'server.mjs')
const session = '6f1c2d3e-4a5b-4c6d-8e7f-901234567890'
const cleared = '0e1d2c3b-4a59-4876-9543-210fedcba987'

afterEach(cleanUpAfterEach)
// A busy machine can take seconds to start node, which the bundle runs under.
setDefaultTimeout(60_000)

beforeAll(() => {
  const build = Bun.spawnSync(['bun', 'run', 'build', '--outfile', bundle], { cwd: pluginRoot })
  expect(build.exitCode).toBe(0)
})

afterAll(() => rmSync(bundleDirectory, { recursive: true, force: true }))

/** The environment Claude Code starts the bundle with, with a home of the
 * test's own and whatever else `environment` adds. */
const startedIn = (home: string, environment: Record<string, string> = {}) => ({
  PATH: process.env['PATH'] ?? '',
  HOME: home,
  XDG_STATE_HOME: join(home, 'state'),
  XDG_RUNTIME_DIR: join(home, 'run'),
  ...environment,
})

/** The bundle, started as Claude Code starts it, handing each notification
 * it sends to `notified`. */
const theBundle = async (
  home: string,
  environment: Record<string, string> = {},
  notified: (notification: JSONRPCNotification) => void = () => {},
) => {
  const client = new Client({ name: 'session', version: '0' })
  client.fallbackNotificationHandler = async (notification) =>
    notified(notification as JSONRPCNotification)
  await client.connect(
    new StdioClientTransport({
      command: 'node',
      args: [bundle],
      env: startedIn(home, environment),
    }),
  )
  cleanUp.push(() => client.close())
  return client
}

test('the server sends a channel message to the session', async () => {
  const { watches } = await someWatches(aPrivateDirectory(), undefined, [])
  const server = buildServer(watches, Effect.undefined)
  const client = new Client({ name: 'session', version: '0' })
  const received = new Promise<JSONRPCNotification>((resolve) => {
    client.fallbackNotificationHandler = async (notification) =>
      resolve(notification as JSONRPCNotification)
  })
  const [clientSide, serverSide] = InMemoryTransport.createLinkedPair()
  await server.connect(serverSide)
  await client.connect(clientSide)

  await Effect.runPromise(
    tellSession(server, 'The watcher is down.', { is: 'watcher', watcher: 'down' }),
  )

  expect(await received).toEqual({
    jsonrpc: '2.0',
    method: 'notifications/claude/channel',
    params: { content: 'The watcher is down.', meta: { watcher: 'down' } },
  })
  await client.close()
})

test('a block carries only the attributes its kind publishes', () => {
  // @ts-expect-error a watcher block names no project
  const named: Block = { is: 'watcher', watcher: 'down', project: 'summit-works' }
  // @ts-expect-error a watcher is down or answering
  const unpublished: Block = { is: 'watcher', watcher: 'asleep' }

  expect([named, unpublished]).toHaveLength(2)
})

test('the bundle runs under node and declares the channel', async () => {
  const client = await theBundle(aPrivateDirectory())

  expect(client.getServerCapabilities()?.experimental).toEqual({
    'claude/channel': {},
  })
})

test('the bundle tells a session what its tools are for, how a change reads and when to unwatch', async () => {
  const client = await theBundle(aPrivateDirectory())
  const instructions = client.getInstructions() ?? ''

  for (const tool of ['`watch`', '`unwatch`', '`watching`']) {
    expect(instructions).toContain(tool)
  }
  expect(instructions).toContain('<channel source="beady-eye"')
  expect(instructions).toMatch(/lasts until `unwatch`/)
  expect(instructions).toMatch(/holds is watched without asking/)
  expect(instructions).toMatch(/restart/)
  expect(instructions).toContain('watches="unreadable"')
  expect(instructions).toContain('watches="unkept"')
})

test('a bundle started again under the session watches its beads before any tool is called', async () => {
  const home = aPrivateDirectory()
  mkdirSync(join(home, 'run', 'beady-eye'), { recursive: true })
  const watcher = await aWatcherAt(join(home, 'run', 'beady-eye', 'watcher.sock'))
  const first = await theBundle(home, { CLAUDE_CODE_SESSION_ID: session })
  const watching = first.callTool({
    name: 'watch',
    arguments: {
      id: 'smt-4kd3p.20',
      project: 'summit-works',
    },
  })
  ;(await watcher.next()).connection.end()
  await watching
  await first.close()

  await theBundle(home, { CLAUDE_CODE_SESSION_ID: session })

  expect((await watcher.next()).asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
})

test('a bundle started again under the session tells it of a bead that changed while it was away', async () => {
  const home = aPrivateDirectory()
  mkdirSync(join(home, 'run', 'beady-eye'), { recursive: true })
  const watcher = await aWatcherAt(join(home, 'run', 'beady-eye', 'watcher.sock'))
  const bead = (status: string) => ({
    line: 'bead',
    project: 'summit-works',
    ready: false,
    row: { id: 'smt-4kd3p.20', title: 'guard the gate', status },
  })
  const freshness = {
    line: 'freshness',
    project: 'summit-works',
    as_of: '2026-08-30T10:22:14Z',
    tracker: 'ok',
    events: 'off',
    protocol: 1,
  }
  const first = await theBundle(home, { CLAUDE_CODE_SESSION_ID: session })
  const watching = first.callTool({
    name: 'watch',
    arguments: {
      id: 'smt-4kd3p.20',
      project: 'summit-works',
    },
  })
  ;(await watcher.next()).connection.write(said(bead('blocked'), freshness))
  await watching
  await first.close()

  const told = new Promise<JSONRPCNotification>((resolve) =>
    theBundle(home, { CLAUDE_CODE_SESSION_ID: session }, resolve),
  )
  ;(await watcher.next()).connection.write(said(bead('closed'), freshness))

  expect((await told).params).toEqual({
    content:
      'smt-4kd3p.20 in summit-works, "guard the gate", has changed.\n- Its status went from blocked to closed.',
    meta: {
      project: 'summit-works',
      id: 'smt-4kd3p.20',
      status: 'closed',
      ready: 'false',
    },
  })
})

/** Start the bundle, close its input as a session does when it goes, and
 * say how the bundle exited. */
const exitOnClosedInput = async (home: string) => {
  const started = Bun.spawn(['node', bundle], {
    stdin: 'pipe',
    stdout: 'ignore',
    env: startedIn(home, { CLAUDE_CODE_SESSION_ID: session }),
  })
  cleanUp.push(() => started.kill('SIGKILL'))

  await started.stdin.end()

  return started.exited
}

test('the bundle stops when the session closes its input', async () => {
  expect(await exitOnClosedInput(aPrivateDirectory())).toBe(0)
})

test('a bundle watching a bead stops when its session closes its input', async () => {
  const home = aPrivateDirectory()
  mkdirSync(join(home, 'state', 'beady-eye', 'watches'), { recursive: true })
  writeFileSync(
    join(home, 'state', 'beady-eye', 'watches', `${session}.json`),
    JSON.stringify([{ project: 'summit-works', id: 'smt-4kd3p.20' }]),
  )

  expect(await exitOnClosedInput(home)).toBe(0)
})

test('a bundle reads the projects to look in from the bdi config', async () => {
  const home = aPrivateDirectory()
  mkdirSync(join(home, '.config', 'beady-eye'), { recursive: true })
  writeFileSync(
    join(home, '.config', 'beady-eye', 'config.toml'),
    '[watcher]\nsocket = "' +
      join(home, 'watcher.sock') +
      '"\n\n[[projects]]\nname = "harbour"\npath = "/srv/harbour"\n',
  )
  const watcher = await aWatcherAt(join(home, 'watcher.sock'))
  const client = await theBundle(home)

  const watching = client.callTool({
    name: 'watch',
    arguments: { id: 'smt-4kd3p.20' },
  })
  const { connection, asked } = await watcher.next()
  connection.end()
  await watching

  expect(asked).toBe('watch harbour smt-4kd3p.20\n')
})

/** Leave `id` as the plugin's hooks do, for the Claude Code process `pid`. */
const handOver = (home: string, pid: number, id: string) => {
  const sessions = join(home, 'run', 'beady-eye', 'sessions')
  mkdirSync(sessions, { recursive: true })
  writeFileSync(join(sessions, `${pid}.writing`), id)
  renameSync(join(sessions, `${pid}.writing`), join(sessions, String(pid)))
}

/** A bundle started as Claude Code starts it, by this process, watching
 * smt-4kd3p.20 under `session`. */
const aBundleWatching = async (home: string) => {
  mkdirSync(join(home, 'run', 'beady-eye'), { recursive: true })
  const watcher = await aWatcherAt(join(home, 'run', 'beady-eye', 'watcher.sock'))
  const client = await theBundle(home, { CLAUDE_CODE_SESSION_ID: session })
  const watching = client.callTool({
    name: 'watch',
    arguments: { id: 'smt-4kd3p.20', project: 'summit-works' },
  })
  const first = await watcher.next()
  first.connection.end()
  await watching
  return { watcher, client, first }
}

test('a bundle learns of a cleared session from the id its hooks leave, before any tool is called', async () => {
  const home = aPrivateDirectory()
  const { watcher, first } = await aBundleWatching(home)

  handOver(home, process.pid, cleared)

  expect(first.asked).toBe(`watch summit-works smt-4kd3p.20 ${session}\n`)
  expect((await watcher.next()).asked).toBe(`watch summit-works smt-4kd3p.20 ${cleared}\n`)
})

test('a call is served under the id the hooks left, though the bundle saw no change to it', async () => {
  const home = aPrivateDirectory()
  mkdirSync(join(home, 'run', 'beady-eye'), { recursive: true })
  const watcher = await aWatcherAt(join(home, 'run', 'beady-eye', 'watcher.sock'))
  handOver(home, process.pid, cleared)
  const client = await theBundle(home, { CLAUDE_CODE_SESSION_ID: session })

  const watching = client.callTool({
    name: 'watch',
    arguments: { id: 'smt-4kd3p.20', project: 'summit-works' },
  })
  const { connection, asked } = await watcher.next()
  connection.end()
  await watching

  expect(asked).toBe(`watch summit-works smt-4kd3p.20 ${cleared}\n`)
})

test('the id is read from the nearest Claude Code process the bundle runs under', async () => {
  const home = aPrivateDirectory()
  const { watcher, client } = await aBundleWatching(home)
  handOver(home, process.pid, cleared)
  handOver(home, process.ppid, '9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d')

  await client.callTool({ name: 'watching', arguments: {} })

  expect((await watcher.next()).asked).toBe(`watch summit-works smt-4kd3p.20 ${cleared}\n`)
})

test('a bundle whose hooks leave no session id serves its calls and keeps nothing for a session', async () => {
  const home = aPrivateDirectory()
  handOver(home, process.pid, 'not a session id')
  const client = await theBundle(home)

  const answer = await client.callTool({ name: 'watching', arguments: {} })

  expect(answer.isError).toBeFalsy()
  const keeping = join(home, 'state', 'beady-eye', 'watches')
  expect(existsSync(keeping) ? readdirSync(keeping) : []).toEqual([])
})
