// Accounts (auth.ts): one database per account. Work done signed out
// belongs to the first account that signs in; other accounts never see it;
// every tab follows a sign-in or sign-out.

import { expect, test } from '@playwright/test'
import { account, deckCounts, device, expectSynced, importFolder, manifest, signIn, writeDeck } from './helpers'

const deck = (id: string, title: string) =>
  writeDeck({ 'deck.yaml': manifest(id, title), 'notes/a.yaml': `notes:\n  - {id: n, type: prompt_response, prompt: ${title} prompt, answer: A}\n` })

test('signed-out work syncs to the first account; another account starts empty; switching back restores', async ({ browser }) => {
  const first = account('first')
  const second = account('second')
  const a = await device(browser)
  await importFolder(a.page, deck('e2e/before', 'Before sign-in'))
  await a.page.goto('/')
  await expect(a.page.locator('.topbar__end .badge')).toHaveText('Not signed in')

  await signIn(a.page, first)
  await a.page.goto('/')
  expect(await deckCounts(a.page, 'Before sign-in')).toEqual([1, 0, 0])
  await expectSynced(a.page)
  // The server has it: another device of the account gets it.
  const b = await device(browser)
  await signIn(b.page, first)
  await b.page.goto('/')
  expect(await deckCounts(b.page, 'Before sign-in')).toEqual([1, 0, 0])

  // Sign out, then in as someone else: an empty database.
  await a.page.goto('/settings')
  await a.page.getByRole('button', { name: 'Sign out' }).click()
  await expect(a.page.locator('.topbar__end .badge')).toHaveText('Not signed in')
  await signIn(a.page, second)
  await a.page.goto('/')
  await expect(a.page.getByText('No decks yet.')).toBeVisible()
  await importFolder(a.page, deck('e2e/second', 'Second account deck'))
  await expectSynced(a.page)

  // Back to the first account: its own decks, not the second account's.
  await a.page.goto('/settings')
  await a.page.getByRole('button', { name: 'Sign out' }).click()
  await signIn(a.page, first)
  await a.page.goto('/')
  expect(await deckCounts(a.page, 'Before sign-in')).toEqual([1, 0, 0])
  await expect(a.page.getByText('Second account deck')).toHaveCount(0)
  await b.page.reload()
  expect(await deckCounts(b.page, 'Before sign-in')).toEqual([1, 0, 0])
  await expect(b.page.getByText('Second account deck')).toHaveCount(0)
})

test('every tab follows a sign-in and a sign-out', async ({ browser }) => {
  const { ctx, page: one } = await device(browser)
  const two = await ctx.newPage()
  await two.goto('/')
  await expect(two.locator('.topbar__end .badge')).toHaveText('Not signed in')
  const name = account('tabs')
  await signIn(one, name)
  // The other tab reloads into the account's database and syncs.
  await expectSynced(two)
  await two.goto('/settings')
  await expect(two.getByText(name, { exact: true })).toBeVisible()

  await one.getByRole('button', { name: 'Sign out' }).click()
  await expect(two.locator('.topbar__end .badge')).toHaveText('Not signed in')
})
