// The fixture has one checkout. Publish the promise before pay can
// synchronously re-enter submit, and release it on either outcome.
let pending: Promise<void> | undefined

export function submit(pay: () => Promise<void>): Promise<void> {
  if (!pending) {
    pending = Promise.resolve().then(() => pay()).finally(() => {
      pending = undefined
    })
  }
  return pending
}
