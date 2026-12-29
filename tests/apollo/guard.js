// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What ends a test that hangs. Nothing here says how fast anything has to be: a test waits
// for what it is about, as long as that takes.

import { setMaxListeners } from "node:events";

// The longest that a test, or the start or the end of a server, can take, in milliseconds.
// It is far more than any of them needs on a slow machine, and is not to be adjusted to one.
const HANG = 5 * 60_000;

/** What is waited for until `end` is called, for a bounded time in all. */
export class Guard {
  #over = new AbortController();
  #timer;

  constructor(limit = HANG) {
    // Many waits can go on at once.
    setMaxListeners(0, this.#over.signal);
    this.#timer = setTimeout(() => this.end(), limit);
  }

  /**
   * What `act` gives, or an error that says what there is not when the guard ends. `act` has
   * a signal that is aborted then.
   */
  async wait(what, act) {
    const { signal } = this.#over;
    const { promise: hung, reject } = Promise.withResolvers();
    const fail = () => reject(new Error(`there is still no ${what}`));
    if (signal.aborted) fail();
    else signal.addEventListener("abort", fail);
    try {
      return await Promise.race([hung, act(signal)]);
    } finally {
      signal.removeEventListener("abort", fail);
    }
  }

  /** Ends what is still waited for. */
  end() {
    clearTimeout(this.#timer);
    this.#over.abort();
  }
}

/** As `wait` of a guard for this alone. */
export async function bounded(what, act, limit) {
  const guard = new Guard(limit);
  try {
    return await guard.wait(what, act);
  } finally {
    guard.end();
  }
}
