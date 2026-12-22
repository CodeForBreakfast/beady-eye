import { expect, test } from 'bun:test'
import { Schema } from 'effect'
import { hear, release, type Told } from './news'
import { StatusWord } from './watcher'

const aBead = (comments?: number): Told => ({
  is: 'bead',
  title: 'the daily wallpaper timer calls dms',
  status: Schema.decodeSync(StatusWord)('open'),
  ready: false,
  ...(comments === undefined ? {} : { comments }),
})

test('a comment heard while news is held back is counted from the first count heard, where the session was told none', () => {
  const told = aBead()
  const counted = hear(told, told, aBead(0), [], true)
  const commented = hear(counted.told, aBead(0), aBead(1), [], true)

  expect(release(commented.told, aBead(1))?.uncarried).toBe(1)
})
