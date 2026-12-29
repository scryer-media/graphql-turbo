// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The servers that the tests talk to, and an Apollo Client that talks to one.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";

import { ApolloClient, HttpLink, InMemoryCache } from "@apollo/client";
import { GraphQL17Alpha9Handler } from "@apollo/client/incremental";
import { GraphQLWsLink } from "@apollo/client/link/subscriptions";
import { createClient } from "graphql-ws";

import { Guard, bounded } from "./guard.js";
import { Connection } from "./http2.js";

const REPOSITORY = new URL("../..", import.meta.url);

/**
 * Builds an example, with `@defer` and `@stream` or without, and gives the path of the
 * program. It is the same path for both, so one has to be started before the next is built.
 */
export async function build(integration, example, { incremental = true } = {}) {
  const cargo = spawn(
    "cargo",
    [
      ...["build", "--locked", "-p", integration, "--example", example],
      ...["--features", `${integration}/ws`],
      ...(incremental ? ["--features", `${integration}/incremental-delivery`] : []),
      "--message-format=json-render-diagnostics",
    ],
    { cwd: REPOSITORY, stdio: ["ignore", "pipe", "inherit"] },
  );
  const ended = once(cargo, "exit");
  let path;
  for await (const line of createInterface({ input: cargo.stdout })) {
    const message = JSON.parse(line);
    if (message.executable && message.target.name === example) path = message.executable;
  }
  const [code] = await ended;
  if (code !== 0 || !path) throw new Error(`cargo did not build ${example}`);
  return path;
}

/** A server that runs. */
export class Program {
  static async start(path, args = [], limit) {
    const child = spawn(path, args, { stdio: ["pipe", "pipe", "inherit"] });
    const ended = once(child, "exit");
    const line = once(createInterface({ input: child.stdout }), "line");
    try {
      const either = () =>
        Promise.race([
          line.then(([text]) => Number(text)),
          ended.then(([code]) => {
            throw new Error(`the server ended with ${code} before it had a port`);
          }),
        ]);
      const port = await bounded(`port of ${path}`, either, limit);
      return new Program(child, ended, `http://127.0.0.1:${port}`);
    } catch (error) {
      child.kill("SIGKILL");
      throw error;
    }
  }

  constructor(child, ended, url) {
    this.child = child;
    this.ended = ended;
    this.url = url;
  }

  /** Ends the server, and is done when its process is gone. */
  async stop() {
    this.child.stdin.end();
    try {
      const [code] = await bounded("end of the server", () => this.ended);
      assert.equal(code, 0);
    } catch (error) {
      this.child.kill("SIGKILL");
      throw error;
    }
  }
}

/**
 * One of the schemas of a server. `url` is a function, as the server starts later. With
 * `http2` all clients share one connection. `unseen` says why the server does not see at
 * once that a client left, if it does not. A test is between `enter` and `leave`, and what
 * it waits for has one `limit` in all, which only a test of that gives.
 */
export class Server {
  observed = [];
  transports = [];

  constructor(url, { http2 = false, unseen = false, limit } = {}) {
    this.url = url;
    this.unseen = unseen;
    this.limit = limit;
    if (http2) this.connection = new Connection(url);
  }

  /** Begins a test. */
  enter() {
    this.guard = new Guard(this.limit);
  }

  async #ask(path, options) {
    return this.guard.wait(`answer to ${path}`, async (signal) => {
      const response = await fetch(this.url() + path, { ...options, signal });
      const text = await response.text();
      if (!response.ok) throw new Error(`${path}: status ${response.status}`);
      return text;
    });
  }

  async open(...gates) {
    for (const gate of gates) await this.#ask(`/open/${gate}`, { method: "POST" });
  }

  /** How many resolvers wait at a gate. */
  async running(gate) {
    return Number(await this.#ask(`/running/${gate}`));
  }

  /** How many requests with GraphQL came. */
  async requests() {
    return Number(await this.#ask("/requests"));
  }

  /** How many requests with GraphQL it has not begun to answer. */
  async busy() {
    return Number(await this.#ask("/busy"));
  }

  /**
   * Waits until `done` gives something else than `undefined`. It asks again after each
   * answer of the server, so that both have a turn.
   */
  async until(what, done) {
    return this.guard.wait(what, async (signal) => {
      while (!signal.aborted) {
        const found = await done();
        if (found !== undefined) return found;
        await this.running("nothing");
      }
    });
  }

  async untilRunning(gate, count) {
    await this.until(`count of ${count} at ${gate}`, async () =>
      (await this.running(gate)) === count ? true : undefined,
    );
  }

  /** What a promise of the client gives. */
  async settled(promise) {
    return this.guard.wait("answer to the client", () => promise);
  }

  /**
   * A client, and the requests it has made. `keepBodies` keeps the text of each answer
   * too, for which the answer is read to its end whatever the client does: `received` has
   * what is there so far. `through` can give the client another body to read. `headers` are
   * sent with each request. `change` can give other options for `fetch` than the link did.
   * `url` is another way to the server.
   */
  client({
    url = this.url(),
    path = "/graphql",
    keepBodies = false,
    through = (body) => body,
    change = (options) => options,
    headers,
    before = [],
    link = (options) => new HttpLink(options),
    ...options
  } = {}) {
    const requests = [];
    const last = link({
      uri: url + path,
      headers,
      fetch: async (url, given) => {
        const options = await change(given);
        const request = {
          method: options.method,
          accept: new Headers(options.headers).get("accept"),
          body: typeof options.body === "string" ? JSON.parse(options.body) : options.body,
          parameters: new URL(url).searchParams,
        };
        requests.push(request);
        const response = await (this.connection ?? globalThis).fetch(url, options);
        request.status = response.status;
        request.type = response.headers.get("content-type");
        if (!response.body) return response;
        let body = response.body;
        if (keepBodies) {
          let copy;
          [body, copy] = body.tee();
          request.received = "";
          request.answer = this.guard.wait("end of the answer", () => read(copy, request));
          // It is awaited by a test that wants it, and fails if the client leaves.
          request.answer.catch(() => {});
        }
        return new Response(through(body), response);
      },
    });
    const client = new ApolloClient({
      cache: new InMemoryCache(),
      link: before.reduceRight((next, link) => link.concat(next), last),
      incrementalHandler: new GraphQL17Alpha9Handler(),
      ...options,
    });
    return { client, requests };
  }

  /** Runs a query as a component does, and gives its results one after the other. */
  watch(client, query, { leaveAtEnd = false, ...options } = {}) {
    const observable = client.watchQuery({ query, errorPolicy: "all", ...options });
    return this.results(observable, leaveAtEnd);
  }

  results(observable, leaveAtEnd = false) {
    const results = new Results(this, observable, leaveAtEnd);
    this.observed.push(results);
    return results;
  }

  /** The results of a subscription. */
  subscribe(client, query, options = {}) {
    return this.results(client.subscribe({ query, errorPolicy: "all", ...options }));
  }

  /**
   * As `client`, but all operations go through a WebSocket, as the package `graphql-ws`
   * has it. `sockets` are those that it has opened, one after the other. The options are
   * those of `createClient`, and it tries again without waiting.
   */
  socketClient({ path = "/ws", url = this.url() + path, socket = WebSocket, ...options } = {}) {
    const sockets = [];
    const transport = createClient({
      url,
      webSocketImpl: recorded(socket, sockets),
      retryWait: async () => {},
      ...options,
    });
    this.transports.push(transport);
    const client = new ApolloClient({
      cache: new InMemoryCache(),
      link: new GraphQLWsLink(transport),
      incrementalHandler: new GraphQL17Alpha9Handler(),
    });
    return { client, sockets };
  }

  /** Ends the WebSockets of two paths, as a server does that stops. */
  async stopSockets() {
    await this.#ask("/stop", { method: "POST" });
  }

  /** Ends the answers in parts of `/parts-end`, as a server does that stops. */
  async stopParts() {
    await this.#ask("/stop-parts", { method: "POST" });
  }

  /** Ends what a test has begun. */
  leave() {
    for (const results of this.observed.splice(0)) results.stop();
    for (const transport of this.transports.splice(0)) transport.terminate();
    this.guard.end();
  }
}

/** A WebSocket that keeps the messages, and adds itself to `sockets`. */
function recorded(Socket, sockets) {
  return class extends Socket {
    sent = [];
    received = [];
    closed;

    constructor(...options) {
      super(...options);
      sockets.push(this);
      this.addEventListener("message", ({ data }) => this.received.push(JSON.parse(data)));
      this.addEventListener("close", ({ code }) => (this.closed = code));
    }

    send(text) {
      this.sent.push(JSON.parse(text));
      super.send(text);
    }
  };
}

/** Reads a body to its end. */
async function read(body, request) {
  const decoder = new TextDecoder();
  for await (const piece of body) request.received += decoder.decode(piece, { stream: true });
  return request.received;
}

class Results {
  /** What the client has given and no test has taken yet. */
  waiting = [];
  /** Tells `next` that there is something. */
  #came = () => {};

  constructor(server, observable, leaveAtEnd) {
    this.server = server;
    this.subscription = observable.subscribe({
      next: (result) => {
        // The state before there is an answer.
        if (result.loading && result.data === undefined) return;
        this.#add(result);
        if (leaveAtEnd && !result.loading) this.stop();
      },
      error: (error) => this.#add({ thrown: error }),
      complete: () => this.#add({ ended: true }),
    });
  }

  #add(result) {
    this.waiting.push(result);
    this.#came();
  }

  /** The next thing that the client gives, also an error or the end. */
  async take() {
    await this.server.guard.wait("next result", async () => {
      while (this.waiting.length === 0) await new Promise((resolve) => (this.#came = resolve));
    });
    return this.waiting.shift();
  }

  /** The next result, whatever it is. */
  async next() {
    const result = await this.take();
    if (result.thrown) throw result.thrown;
    return result;
  }

  /**
   * The next result, which is not the last one. The client calls the data "streaming" only
   * while a `@defer` is pending. While items of a `@stream` are missing, `loading` alone
   * says so.
   */
  async partial(data, dataState = "streaming") {
    const result = await this.next();
    assert.deepEqual(plain(result.data), data);
    assert.equal(result.error, undefined);
    assert.equal(result.loading, true);
    assert.equal(result.dataState, dataState);
  }

  /** The next result, which is the last one, and has everything. */
  async whole(data) {
    await this.#last(await this.next(), data);
  }

  /** As `whole`, but that a list is at its end can come after its last item. */
  async wholeList(data) {
    let result = await this.next();
    while (result.loading) {
      assert.deepEqual(plain(result.data), data);
      result = await this.next();
    }
    await this.#last(result, data);
  }

  async #last(result, data) {
    assert.deepEqual(plain(result.data), data);
    assert.equal(result.error, undefined);
    assert.equal(result.loading, false);
    assert.equal(result.dataState, "complete");
    await this.quiet();
  }

  /** The results up to the one that is no longer loading. */
  async rest() {
    const results = [];
    do results.push(await this.next());
    while (results.at(-1).loading);
    await this.quiet();
    return results;
  }

  /** The results of a subscription up to its end. */
  async events() {
    const events = [];
    for (;;) {
      const result = await this.next();
      if (result.ended) return events;
      events.push({ data: plain(result.data), error: result.error });
    }
  }

  /** Nothing comes from the client without the server doing more. */
  async quiet() {
    await this.server.running("nothing");
    assert.deepEqual(this.waiting, []);
  }

  stop() {
    this.subscription.unsubscribe();
  }
}

/** The data without the names of types, which the client asks for by itself. */
export function plain(data) {
  if (data === undefined) return undefined;
  return JSON.parse(JSON.stringify(data), (_, value) => {
    if (value !== null && typeof value === "object") delete value.__typename;
    return value;
  });
}

/** A body that is read only while `isOpen`, which gets the bytes read so far, says so. */
export function held(body, isOpen) {
  const reader = body.getReader();
  let bytes = 0;
  return new ReadableStream(
    {
      async pull(controller) {
        await isOpen(bytes);
        const { done, value } = await reader.read();
        if (done) {
          controller.close();
          return;
        }
        bytes += value.length;
        controller.enqueue(value);
      },
      cancel: (reason) => reader.cancel(reason),
    },
    { highWaterMark: 0 },
  );
}

export const PARTS = /^multipart\/mixed/;
export const JSON_TYPE = /^application\/(graphql-response\+)?json/;

/** The payloads of an answer. No text in JSON has the end of a line in it. */
export async function payloads({ answer, type }) {
  const text = await answer;
  if (!PARTS.test(type)) return [JSON.parse(text)];
  const boundary = /boundary="?([^";]+)/.exec(type)[1];
  const parts = text.split(`\r\n--${boundary}`);
  assert.equal(parts.at(-1).trim(), "--");
  return parts.slice(1, -1).map((part) => JSON.parse(part.slice(part.indexOf("\r\n\r\n"))));
}
