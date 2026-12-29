// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The server that the tests talk to, and an Apollo Client that talks to it.

import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";

import { ApolloClient, HttpLink, InMemoryCache } from "@apollo/client";
import { GraphQL17Alpha9Handler } from "@apollo/client/incremental";

const REPOSITORY = new URL("../..", import.meta.url);

// How many answers of the server a test waits through for something to happen. It is
// not a time: the server has one thread, so with each answer it has also had a turn to
// do the thing that is waited for. A server that gives no answer at all fails the
// request, by the limit that `fetch` has for the head of an answer.
const TURNS = 5_000;

export async function startServer() {
  const program = spawn(
    "cargo",
    [
      ...["run", "--locked", "-p", "graphql-turbo-axum"],
      ...["--example", "apollo", "--features", "incremental-delivery"],
    ],
    { cwd: REPOSITORY, stdio: ["pipe", "pipe", "inherit"] },
  );
  // `exit` and not `close`, so that a program that fails is seen at once.
  const ended = once(program, "exit");
  const line = once(createInterface({ input: program.stdout }), "line");
  const port = await Promise.race([
    line.then(([text]) => Number(text)),
    ended.then(([code]) => {
      throw new Error(`the server ended with ${code} before it had a port`);
    }),
  ]);
  return new Server(program, ended, `http://127.0.0.1:${port}`);
}

class Server {
  constructor(program, ended, url) {
    this.program = program;
    this.ended = ended;
    this.url = url;
  }

  /** Ends the server, and is done when its process is gone. */
  async stop() {
    this.program.stdin.end();
    const [code] = await this.ended;
    if (code !== 0) throw new Error(`the server ended with ${code}`);
  }

  async open(gate) {
    const response = await fetch(`${this.url}/open/${gate}`, { method: "POST" });
    if (!response.ok) throw new Error(`the gate did not open: ${response.status}`);
    await response.arrayBuffer();
  }

  /** How many resolvers wait at a gate. */
  async running(gate) {
    const response = await fetch(`${this.url}/running/${gate}`);
    return Number(await response.text());
  }

  /** Waits until `done` gives something else than `undefined`, for a bounded number of turns. */
  async until(what, done) {
    for (let turn = 0; turn < TURNS; turn++) {
      const found = await done();
      if (found !== undefined) return found;
      await this.running("nothing");
    }
    throw new Error(`there is still no ${what}`);
  }

  async untilRunning(gate, count) {
    await this.until(`count of ${count} at ${gate}`, async () =>
      (await this.running(gate)) === count ? true : undefined,
    );
  }

  /**
   * A client, and the requests it has made. `keepBodies` keeps the text of each answer
   * too, for which the answer is read to its end whatever the client does.
   */
  client({ path = "/graphql", keepBodies = false, before = [] } = {}) {
    const requests = [];
    const http = new HttpLink({
      uri: this.url + path,
      fetch: async (url, options) => {
        const request = {
          accept: new Headers(options.headers).get("accept"),
          body: JSON.parse(options.body),
        };
        requests.push(request);
        const response = await fetch(url, options);
        request.status = response.status;
        request.type = response.headers.get("content-type");
        if (keepBodies) request.answer = response.clone().text();
        return response;
      },
    });
    const client = new ApolloClient({
      cache: new InMemoryCache(),
      link: before.reduceRight((next, link) => link.concat(next), http),
      incrementalHandler: new GraphQL17Alpha9Handler(),
    });
    return { client, requests };
  }

  /** Runs a query as a component does, and gives its results one after the other. */
  watch(client, query) {
    const observed = client.watchQuery({ query, errorPolicy: "all" });
    return new Results(this, observed);
  }

  results(observable) {
    return new Results(this, observable);
  }
}

class Results {
  /** What the client has given and no test has taken yet. */
  waiting = [];

  constructor(server, observable) {
    this.server = server;
    this.subscription = observable.subscribe({
      next: (result) => {
        // The state before there is an answer.
        if (result.loading && result.data === undefined) return;
        this.waiting.push(result);
      },
      error: (error) => this.waiting.push({ thrown: error }),
      complete: () => this.waiting.push({ ended: true }),
    });
  }

  /** The next result, whatever it is. */
  async next() {
    const result = await this.server.until("next result", async () => this.waiting.shift());
    if (result.thrown) throw result.thrown;
    return result;
  }

  /** The results up to the one that is no longer loading. */
  async rest() {
    const results = [];
    do results.push(await this.next());
    while (results.at(-1).loading);
    return results;
  }

  stop() {
    this.subscription.unsubscribe();
  }
}

/** The data without the names of types, which the client asks for by itself. */
export function plain(data) {
  return JSON.parse(JSON.stringify(data), (key, value) => {
    if (value !== null && typeof value === "object") delete value.__typename;
    return value;
  });
}

/** The payloads in the text of a multipart answer. */
export function payloads(text, type) {
  const boundary = /boundary="?([^";]+)/.exec(type)[1];
  const parts = text.split(`--${boundary}`);
  if (parts.at(-1).trim() !== "--") throw new Error("the answer has no end");
  return parts.slice(1, -1).map((part) => JSON.parse(part.slice(part.indexOf("\r\n\r\n"))));
}
