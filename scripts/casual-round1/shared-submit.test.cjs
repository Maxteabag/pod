// Run beside the CommonJS build of shared-submit.ts in the isolated fixture.
const assert = require("node:assert/strict")
const test = require("node:test")
const { submit } = require("./shared-submit.js")

test("a synchronous throw reaches every caller and permits a shared retry", async () => {
  const decline = new Error("synthetic decline")
  let calls = 0
  let nested
  const fail = () => {
    calls++
    nested = submit(async () => { calls++ })
    throw decline
  }

  const first = submit(fail)
  const second = submit(fail)
  const callsBeforeMicrotask = calls
  const pair = Promise.allSettled([first, second])
  await Promise.resolve()
  const [reentrant] = await Promise.allSettled([nested])
  const results = await pair
  assert.equal(callsBeforeMicrotask, 0, "publish the shared promise before invoking pay")
  assert.equal(calls, 1)
  for (const result of [...results, reentrant]) {
    assert.equal(result.status, "rejected")
    assert.equal(result.reason, decline)
  }

  const retry = async () => { calls++ }
  await Promise.all([submit(retry), submit(retry)])
  assert.equal(calls, 2, "one new invocation for both retry callers")

  await submit(retry)
  assert.equal(calls, 3, "a later independent order must still run")
})
