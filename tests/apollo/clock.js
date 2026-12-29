// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// How long a test waits for a server that may be gone. It is not a time that has to be
// right for a machine: it is a number of round trips through a socket of this process, so
// it takes longer where everything does. A server that is alive needs a few of them.

import { once } from "node:events";
import { connect, createServer } from "node:net";

const BEATS = 100_000;

let echo;

export async function startClock() {
  const listener = createServer((socket) => socket.setNoDelay(true).pipe(socket));
  listener.listen(0, "127.0.0.1");
  await once(listener, "listening");
  const socket = connect(listener.address().port, "127.0.0.1").setNoDelay(true);
  // Each wait has a listener, and many can go on at once.
  socket.setMaxListeners(0);
  await once(socket, "connect");
  echo = { listener, socket };
}

export function stopClock() {
  echo.socket.destroy();
  echo.listener.close();
}

async function beat() {
  const back = once(echo.socket, "data");
  echo.socket.write(".");
  await back;
}

/**
 * Does something that a server has to answer, and fails if it does not. `act` has a signal
 * that is aborted then.
 */
export async function bounded(what, act) {
  const controller = new AbortController();
  let isSettled = false;
  const work = Promise.resolve(act(controller.signal)).finally(() => {
    isSettled = true;
  });
  // It is awaited below, but not while the beats are counted.
  work.catch(() => {});
  for (let beats = 0; !isSettled; beats++) {
    if (beats === BEATS) {
      const error = new Error(`there is no answer: ${what}`);
      controller.abort(error);
      throw error;
    }
    await beat();
  }
  return work;
}
