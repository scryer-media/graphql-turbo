// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Whether Apollo Client and the servers of the integrations understand each other: queries,
// mutations, subscriptions and files over HTTP, all but files over WebSockets, and the
// answers in parts of `@defer` and `@stream`. With them go batches, hashes in place of
// queries, pages, variables of each kind, and requests above a limit.
//
// To run it, from anywhere in the repository, with Node 24 or later:
//
//     cargo xtask apollo
//
// That installs the packages of the lock file in this folder and runs `node --test`,
// which builds and starts the servers: the example `apollo` of the axum integration and
// `apollo-actix-web` of the actix-web integration. Both serve the schemas in `schema`, one
// of Rust types and one built at run time, and all in `cases` holds for each of the four.
// Each server is built with the feature `incremental-delivery` and without it. What needs
// no `@defer` holds for both. The cases hold again over HTTP/2, on one connection.
//
// No test waits for time to pass, or fails because something is slow: it waits for what it is
// about, and `guard.js` ends one that hangs. A resolver waits at a gate, `{name}-{id of the
// object}`, until the test opens it, so a test decides what the server has and what it has
// not. A name is used by one test only, as a gate stays open.

import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:net";
import { after, afterEach, before, beforeEach, describe, test } from "node:test";

import { clientBehaviour } from "./cases/client.js";
import { errors } from "./cases/errors.js";
import { exchange } from "./cases/exchange.js";
import { forms } from "./cases/forms.js";
import { incrementalKeepalive, stopped, withHalfClosed, withoutParts } from "./cases/keepalive.js";
import { http2, http2Parts } from "./cases/http2.js";
import { limits } from "./cases/limits.js";
import { order } from "./cases/order.js";
import { subscriptions } from "./cases/subscriptions.js";
import { text } from "./cases/text.js";
import { uploadBytes, uploads, uploadsInParts } from "./cases/uploads.js";
import { values } from "./cases/values.js";
import { webSockets, webSocketsWhole } from "./cases/websockets.js";
import { Program, Server, build } from "./server.js";

const SERVERS = [
  ["graphql-turbo-axum", "apollo"],
  ["graphql-turbo-actix-web", "apollo-actix-web"],
];

const ALWAYS = [subscriptions, uploads];
// Not again over HTTP/2.
const HTTP1 = [uploadBytes, webSockets, exchange, limits, values];
const INCREMENTAL = [
  ...[forms, order, errors, text, clientBehaviour],
  ...[incrementalKeepalive, uploadsInParts, stopped],
];

/** Has the cases hold for both schemas of a program. */
function serve(name, [integration, example], options, args, cases, transport) {
  describe(name, () => {
    let program;
    before(async () => {
      program = await Program.start(await build(integration, example, options), args);
    });
    after(() => program?.stop());

    for (const schema of ["static", "dynamic"]) {
      describe(`${schema} schema`, () => {
        const server = new Server(() => `${program.url}/${schema}`, transport);
        beforeEach(() => server.enter());
        afterEach(() => server.leave());
        after(() => server.connection?.close());
        for (const hold of cases) hold(server);
      });
    }
  });
}

for (const [integration, example] of SERVERS) {
  const without = { incremental: false };
  const program = [integration, example];
  serve(integration, program, {}, [], [...ALWAYS, ...HTTP1, ...INCREMENTAL, webSocketsWhole]);
  serve(`${integration} without parts`, program, without, [], [...ALWAYS, ...HTTP1, withoutParts]);
  // actix-web looks at a stream of HTTP/2 only when it sends something.
  const unseen = integration === "graphql-turbo-actix-web" && "actix-web does not see it yet";
  const both = [...ALWAYS, http2, ...INCREMENTAL, http2Parts, ...(unseen ? [withHalfClosed] : [])];
  serve(`${integration} over HTTP/2`, program, {}, [], both, { http2: true, unseen });
}

serve("actix-web with half-closed connections", SERVERS[1], {}, ["--half-closed"], [withHalfClosed]);

describe("what is not there does not hang", () => {
  // What is waited for never comes, so any time is enough.
  const limit = 100;

  test("a server that says nothing", async () => {
    const sockets = [];
    const mute = createServer((socket) => sockets.push(socket)).listen(0, "127.0.0.1");
    await once(mute, "listening");
    const never = { subscribe: () => ({ unsubscribe() {} }) };
    const server = new Server(() => `http://127.0.0.1:${mute.address().port}`, { limit });
    server.enter();
    const missing = [
      [server.running("nothing"), /there is still no answer to \/running\/nothing/],
      [server.untilRunning("nothing", 1), /there is still no count of 1 at nothing/],
      [server.settled(new Promise(() => {})), /there is still no answer to the client/],
      [server.results(never).next(), /there is still no next result/],
    ];
    await Promise.all(missing.map(([waited, message]) => assert.rejects(waited, message)));
    server.leave();
    for (const socket of sockets) socket.destroy();
    mute.close();
  });

  test("a program without a port", async () => {
    const start = Program.start(process.execPath, ["-e", "process.stdin.resume()"], limit);
    await assert.rejects(start, /there is still no port/);
  });
});
