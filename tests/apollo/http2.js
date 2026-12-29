// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// One HTTP/2 connection without TLS, as a proxy in front of a server has one, and a `fetch`
// on it. The `fetch` of Node speaks HTTP/1.1 only without TLS.

import { once } from "node:events";
import { connect } from "node:http2";
import { Readable } from "node:stream";

export class Connection {
  #url;
  #session;

  /** `url` is a function, as the server starts later. */
  constructor(url) {
    this.#url = url;
  }

  /** The session, which is opened once. What is asked of it after its end fails. */
  get session() {
    if (!this.#session) {
      this.#session = connect(this.#url());
      // Each stream fails too then, and a stream belongs to a test.
      this.#session.on("error", () => {});
    }
    return this.#session;
  }

  fetch = async (url, options) => {
    const request = new Request(url, options);
    const { pathname, search } = new URL(url);
    const stream = this.session.request(
      { ":method": request.method, ":path": pathname + search, ...Object.fromEntries(request.headers) },
      { endStream: !request.body, signal: request.signal },
    );
    // Who waits for the head or reads the body gets it too.
    stream.on("error", () => {});
    if (request.body) {
      Readable.fromWeb(request.body)
        .on("error", (error) => stream.destroy(error))
        .pipe(stream);
    }
    const [head] = await once(stream, "response");
    const headers = Object.entries(head).filter(([name]) => !name.startsWith(":"));
    return new Response(Readable.toWeb(stream), { status: head[":status"], headers });
  };

  close() {
    this.#session?.destroy();
  }
}
