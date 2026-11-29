import { afterEach, expect, setDefaultTimeout, test } from 'bun:test'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { Client } from '@modelcontextprotocol/sdk/client/index.js'
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js'
import mcpConfig from '../.mcp.json'
import { aPrivateDirectory, cleanUp, cleanUpAfterEach } from './test-watcher'

const pluginRoot = dirname(dirname(fileURLToPath(import.meta.url)))
// biome-ignore lint/suspicious/noTemplateCurlyInString: Claude Code expands it in .mcp.json.
const pluginRootVariable = '${CLAUDE_PLUGIN_ROOT}'

afterEach(cleanUpAfterEach)
// A busy machine can take seconds to start node.
setDefaultTimeout(60_000)

/** The plugin's server, started as Claude Code starts it from `.mcp.json`,
 * with `${CLAUDE_PLUGIN_ROOT}` standing for this checkout's plugin. */
const theServerAsLaunched = async () => {
  const launch = mcpConfig.mcpServers['beady-eye']
  const home = aPrivateDirectory()
  const client = new Client({ name: 'session', version: '0' })
  await client.connect(
    new StdioClientTransport({
      command: launch.command,
      args: launch.args.map((arg) => arg.replaceAll(pluginRootVariable, pluginRoot)),
      env: {
        PATH: process.env['PATH'] ?? '',
        HOME: home,
        XDG_STATE_HOME: join(home, 'state'),
        XDG_RUNTIME_DIR: join(home, 'run'),
      },
    }),
  )
  cleanUp.push(() => client.close())
  return client
}

test('the plugin starts its server under node, from the bundle it carries', () => {
  expect(mcpConfig.mcpServers['beady-eye']).toEqual({
    command: 'node',
    args: [`${pluginRootVariable}/dist/server.js`],
  })
})

test('the server the plugin starts answers with its watch tools', async () => {
  const client = await theServerAsLaunched()

  const { tools } = await client.listTools()

  expect(tools.map((tool) => tool.name).sort()).toEqual(['unwatch', 'watch', 'watching'])
})
