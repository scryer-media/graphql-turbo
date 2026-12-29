// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What stands between a client and a server: it keeps the bytes that the client sent, and
// can close the first connections without a word.

import { once } from "node:events";
import { connect, createServer } from "node:net";

export class Proxy {
  /** How many connections came. */
  connections = 0;
  #sent = [];
  #sockets = new Set();

  /** Between a client and the server at `url`. The first `refused` connections are closed. */
  static async start(url, { refused = 0 } = {}) {
    const { port, pathname } = new URL(url);
    const proxy = new Proxy();
    proxy.listener = createServer((client) => {
      proxy.connections += 1;
      if (proxy.connections <= refused) {
        client.destroy();
        return;
      }
      const server = connect(Number(port), "127.0.0.1");
      for (const [socket, other] of [
        [client, server],
        [server, client],
      ]) {
        proxy.#sockets.add(socket);
        socket.setNoDelay(true).on("error", () => {});
        socket.on("close", () => {
          proxy.#sockets.delete(socket);
          other.destroy();
        });
      }
      client.on("data", (bytes) => proxy.#sent.push(bytes));
      client.pipe(server);
      server.pipe(client);
    }).listen(0, "127.0.0.1");
    await once(proxy.listener, "listening");
    proxy.url = `http://127.0.0.1:${proxy.listener.address().port}${pathname}`;
    return proxy;
  }

  /**
   * The one request with a length that the client sent: its headers, and its body with a
   * character for each byte.
   */
  request() {
    const text = Buffer.concat(this.#sent).toString("latin1");
    const end = text.indexOf("\r\n\r\n");
    const [line, ...lines] = text.slice(0, end).split("\r\n");
    const headers = new Headers(lines.map((line) => /^([^:]+): *(.*)$/.exec(line).slice(1)));
    const body = text.slice(end + 4);
    return { line, headers, body };
  }

  /** Ends the connections that there are, as a network does that fails. */
  cut() {
    for (const socket of this.#sockets) socket.destroy();
  }

  close() {
    this.listener.close();
    this.cut();
  }
}
