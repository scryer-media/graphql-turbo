// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What else the client does: its cache, its links, and leaving.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";
import { Defer20220824Handler, NotImplementedHandler } from "@apollo/client/incremental";
import { HttpLink } from "@apollo/client";
import { BatchHttpLink } from "@apollo/client/link/batch-http";
import { PersistedQueryLink } from "@apollo/client/link/persisted-queries";
import { print } from "graphql";

import { JSON_TYPE, PARTS, held, plain } from "../server.js";

const sha256 = (text) => createHash("sha256").update(text).digest("hex");

export function clientBehaviour(server) {
  test("the cache has what came in parts", async () => {
    const { client } = server.client();
    const query = gql`{ node(id: 1) { id ... @defer { name slow(gate: "cache") } } }`;
    const results = server.watch(client, query);
    await results.partial({ node: { id: "1" } });
    await server.open("cache-1");
    const whole = { node: { id: "1", name: "node 1", slow: "slow 1" } };
    await results.whole(whole);

    const requests = await server.requests();
    const read = async (query) => {
      const options = { query, fetchPolicy: "cache-first" };
      return plain((await server.settled(client.query(options))).data);
    };
    assert.deepEqual(await read(query), whole);
    assert.deepEqual(await read(gql`{ node(id: 1) { slow(gate: "cache") } }`), {
      node: { slow: "slow 1" },
    });
    assert.equal(await server.requests(), requests);
  });

  for (const fetchPolicy of ["network-only", "no-cache"]) {
    test(`a query that is ${fetchPolicy}`, async () => {
      const { client } = server.client();
      const query = gql`{ node(id: 1) { id ... @defer { slow(gate: "${fetchPolicy}") } } }`;
      const results = server.watch(client, query, { fetchPolicy });
      await results.partial({ node: { id: "1" } });
      const requests = await server.requests();
      await server.open(`${fetchPolicy}-1`);
      await results.whole({ node: { id: "1", slow: "slow 1" } });
      // It asks again, and all is there by now.
      const again = client.query({ query, fetchPolicy });
      const { data, error } = await server.settled(again);
      assert.equal(error, undefined);
      assert.deepEqual(plain(data), { node: { id: "1", slow: "slow 1" } });
      assert.equal(await server.requests(), requests + 1);
    });
  }

  test("a client without a handler sends nothing", async () => {
    const incrementalHandler = new NotImplementedHandler();
    for (const options of [{ incrementalHandler }, { incrementalHandler: undefined }]) {
      const { client, requests } = server.client(options);
      const promise = client.query({ query: gql`{ node(id: 1) { id ... @defer { name } } }` });
      await assert.rejects(server.settled(promise), (error) => {
        assert.ok(!CombinedGraphQLErrors.is(error));
        // What is left of the message without the messages for development.
        assert.match(decodeURIComponent(error.message), /"message":70\b/);
        return true;
      });
      assert.deepEqual(requests, []);
    }
  });

  test("a client with the handler for the draft of 2022 has one response", async () => {
    const { client, requests } = server.client({
      incrementalHandler: new Defer20220824Handler(),
    });
    await server.open("old-1");
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { slow(gate: "old") } } }`,
    );
    await results.whole({ node: { id: "1", slow: "slow 1" } });
    assert.equal(requests.length, 1);
    assert.match(requests[0].accept, /^multipart\/mixed;deferSpec=20220824,/);
    assert.match(requests[0].accept, /application\/json/);
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("a query with GET", async () => {
    const { client, requests } = server.client({
      link: (options) => new HttpLink({ ...options, useGETForQueries: true }),
    });
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { slow(gate: "get") } } }`,
    );
    await results.partial({ node: { id: "1" } });
    assert.equal(requests[0].method, "GET");
    assert.ok(requests[0].parameters.has("query"));
    assert.match(requests[0].type, PARTS);
    await server.open("get-1");
    await results.whole({ node: { id: "1", slow: "slow 1" } });
  });

  test("queries in a batch have one response each", async () => {
    // It sends them once there are two.
    const { client, requests } = server.client({
      link: (options) => new BatchHttpLink({ ...options, batchMax: 2 }),
    });
    await server.open("batch-1", "batch-2");
    const watch = (id) =>
      server.watch(
        client,
        gql`{ node(id: ${id}) { id ... @defer { slow(gate: "batch") } } }`,
      );
    const [one, two] = [watch(1), watch(2)];
    await one.whole({ node: { id: "1", slow: "slow 1" } });
    await two.whole({ node: { id: "2", slow: "slow 2" } });
    assert.equal(requests.length, 1);
    assert.equal(requests[0].body.length, 2);
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("a query that is sent as a hash", async () => {
    const query = gql`{ node(id: 1) { id ... @defer(label: "h") { name slow(gate: "hash") } } }`;
    // The first client finds that the server does not know the hash and sends the text.
    // For the second one the hash is enough.
    for (const hasText of [[false, true], [false]]) {
      const { client, requests } = server.client({ before: [new PersistedQueryLink({ sha256 })] });
      const results = server.watch(client, query);
      await results.partial({ node: { id: "1" } });
      assert.deepEqual(
        requests.map(({ body }) => "query" in body),
        hasText,
      );
      assert.ok(requests.every(({ body }) => "persistedQuery" in body.extensions));
      assert.match(requests.at(-1).type, PARTS);
      await server.open("hash-1");
      if (hasText.length === 2) {
        await results.whole({ node: { id: "1", name: "node 1", slow: "slow 1" } });
      } else {
        const last = (await results.rest()).at(-1);
        assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", slow: "slow 1" } });
      }
    }
  });

  test("a subscription that is sent as a hash", async () => {
    const query = gql`subscription { numbers }`;
    for (const texts of [[undefined, print(query)], [undefined]]) {
      const { client, requests } = server.client({ before: [new PersistedQueryLink({ sha256 })] });
      const results = server.results(client.subscribe({ query, errorPolicy: "all" }));
      const received = [];
      for (;;) {
        const result = await results.next();
        if (result.ended) break;
        assert.equal(result.error, undefined);
        received.push(result.data.numbers);
      }
      assert.deepEqual(received, [1, 2]);
      assert.deepEqual(
        requests.map(({ body }) => body.query),
        texts,
      );
    }
  });

  /** That the client still works after it left. */
  async function works(client) {
    const next = server.watch(client, gql`{ node(id: 3) { id ... @defer { name } } }`);
    await next.partial({ node: { id: "3" } });
    await next.whole({ node: { id: "3", name: "node 3" } });
  }

  test("a client that leaves before the first part", { skip: server.unseen }, async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ node(id: 1) { slow(gate: "leave-a") ... @defer { name } } }`,
    );
    await server.untilRunning("leave-a-1", 1);
    results.stop();
    await server.untilRunning("leave-a-1", 0);
    await works(client);
  });

  test("a client that leaves between two parts", { skip: server.unseen }, async () => {
    const { client, requests } = server.client();
    const results = server.watch(
      client,
      gql`{ nodes(count: 3) { id ... @defer { slow(gate: "leave-b") } } }`,
    );
    await results.partial({ nodes: [{ id: "1" }, { id: "2" }, { id: "3" }] });
    assert.match(requests[0].type, PARTS);
    await server.open("leave-b-2");
    await results.partial({ nodes: [{ id: "1" }, { id: "2", slow: "slow 2" }, { id: "3" }] });
    await server.untilRunning("leave-b-1", 1);
    await server.untilRunning("leave-b-3", 1);
    results.stop();
    await server.untilRunning("leave-b-1", 0);
    await server.untilRunning("leave-b-3", 0);
    await works(client);
  });

  test("a client that leaves with the last part, before the body ends", async () => {
    const { client } = server.client();
    // It leaves while the client hands over the last part. The delimiter after that part
    // is not read then.
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { slow(gate: "leave-c") } } }`,
      { leaveAtEnd: true },
    );
    await results.partial({ node: { id: "1" } });
    await server.open("leave-c-1");
    await results.whole({ node: { id: "1", slow: "slow 1" } });
    await server.untilRunning("leave-c-1", 0);
    await works(client);
  });

  /**
   * A deferred part of 8 MB for each of `texts`, and another one that is not there while
   * it is sent.
   */
  const large = (gate, texts = 1) => {
    const say = (_, at) => `say${at}: say(text: "x", times: ${8 * 1024 * 1024})`;
    return gql`{
      node(id: 1) {
        id
        ... @defer { slow(gate: "${gate}-a") ${Array.from({ length: texts }, say).join(" ")} }
        ... @defer { other: slow(gate: "${gate}-b") }
      }
    }`;
  };

  test("a client that leaves while a large part is on the way", async () => {
    const SOME = 100_000;
    let taken = 0;
    const never = new Promise(() => {});
    const { client } = server.client({
      through: (body) =>
        held(body, (bytes) => {
          taken = bytes;
          return bytes > SOME ? never : undefined;
        }),
    });
    const results = server.watch(client, large("cut"));
    await results.partial({ node: { id: "1" } });
    await server.untilRunning("cut-b-1", 1);
    await server.open("cut-a-1");
    await server.until("piece of the part", async () => (taken > SOME ? true : undefined));
    assert.equal(await server.running("cut-b-1"), 1);
    await results.quiet();
    results.stop();
    await server.untilRunning("cut-b-1", 0);
    // It takes no more than some of each body, which is enough for this.
    await works(client);
  });

  test("a client that stops reading loses its answer in parts", async () => {
    let release;
    let gate = Promise.resolve();
    const { client } = server.client({
      path: "/write-timeout",
      through: (body) => held(body, () => gate),
    });
    // What the server and the system keep for a client counts as taken, and Linux can keep
    // 10 MB for one connection by default: 4 to send and 6 that are received. So the part
    // is more than three times that, or a server may be done with it and never notice.
    const results = server.watch(client, large("stall", 4));
    await results.partial({ node: { id: "1" } });
    await server.untilRunning("stall-b-1", 1);
    gate = new Promise((resolve) => (release = resolve));
    await server.open("stall-a-1");
    await server.untilRunning("stall-b-1", 0);
    // It gets what was on the way, and then hears that this was not all.
    release();
    const last = (await results.rest()).at(-1);
    assert.ok(last.error, JSON.stringify(last));
    assert.ok(!CombinedGraphQLErrors.is(last.error));
    assert.equal(last.data?.node.other, undefined);
  });

  for (const isShared of [true, false]) {
    test(`a refetch while parts are open, ${isShared ? "in one request" : "in a second one"}`, async () => {
      const name = `refetch-${isShared}`;
      const query = gql`{
        count(name: "${name}")
        node(id: 1) { id ... @defer { slow(gate: "${name}") } }
      }`;
      const { client, requests } = server.client();
      const observable = client.watchQuery({
        query,
        context: { queryDeduplication: isShared },
      });
      const results = server.results(observable);
      await results.partial({ count: 1, node: { id: "1" } });
      const again = observable.refetch();
      // The client does not ask twice for what is still on its way, unless it is told to.
      const count = isShared ? 1 : 2;
      if (!isShared) {
        let result;
        do result = await results.next();
        while (result.data.count !== count);
        assert.deepEqual(plain(result.data), { count, node: { id: "1" } });
        assert.equal(result.dataState, "streaming");
      }
      await server.open(`${name}-1`);
      const whole = { count, node: { id: "1", slow: "slow 1" } };
      const { data, error } = await server.settled(again);
      assert.equal(error, undefined);
      assert.deepEqual(plain(data), whole);
      const last = (await results.rest()).at(-1);
      assert.equal(last.error, undefined);
      assert.equal(last.dataState, "complete");
      assert.deepEqual(plain(last.data), whole);
      assert.equal(requests.length, count);
      for (const { type } of requests) assert.match(type, PARTS);
      await server.untilRunning(`${name}-1`, 0);
    });
  }

  test("a query that gets its object from the parts of another query", async () => {
    const { client, requests } = server.client();
    const parts = server.watch(
      client,
      gql`{ node(id: 7) { id ... @defer { name slow(gate: "fill") } } }`,
    );
    await parts.partial({ node: { id: "7" } });
    const query = gql`{ node(id: 7) { name slow(gate: "fill") } }`;
    const other = server.watch(client, query, { fetchPolicy: "cache-only" });
    // It has nothing while the part is not there.
    const none = await other.next();
    assert.deepEqual([none.data, none.dataState], [undefined, "empty"]);
    await server.open("fill-7");
    await parts.whole({ node: { id: "7", name: "node 7", slow: "slow 7" } });
    await other.whole({ node: { name: "node 7", slow: "slow 7" } });
    assert.equal(requests.length, 1);
  });

  test("a query whose object is changed by the parts of another query", async () => {
    const { client, requests } = server.client();
    const other = server.watch(client, gql`{ node(id: 8000) { id name } }`);
    await other.whole({ node: { id: "8000", name: "node 8000" } });
    // Another client does this, so the first one does not know of it.
    await server.open("elsewhere-8000");
    const rename = gql`mutation {
      rename(id: 8000, name: "new", gate: "elsewhere") { id name }
    }`;
    await server.settled(server.client().client.mutate({ mutation: rename }));

    const parts = server.watch(
      client,
      gql`{ node(id: 8000) { id ... @defer { name slow(gate: "changed") } } }`,
      { fetchPolicy: "network-only" },
    );
    await parts.partial({ node: { id: "8000" } });
    await other.quiet();
    await server.open("changed-8000");
    await parts.whole({ node: { id: "8000", name: "new", slow: "slow 8000" } });
    await other.whole({ node: { id: "8000", name: "new" } });
    assert.equal(requests.length, 2);
  });

  test("one header Accept for all operations", async () => {
    const forParts = "multipart/mixed;incrementalSpec=v0.2";
    const forEvents = "multipart/mixed;boundary=graphql;subscriptionSpec=1.0";
    const query = gql`{ node(id: 1) { id ... @defer { name } } }`;
    const mutation = gql`mutation { change(id: 1) { id ... @defer { name } } }`;
    const node = { id: "1", name: "node 1" };
    for (const both of [
      [forParts, forEvents],
      [forEvents, forParts],
    ]) {
      const accept = [...both, "application/graphql-response+json"].join(",");
      const { client, requests } = server.client({
        change: (options) => ({ ...options, headers: { ...options.headers, accept } }),
      });
      const results = server.watch(client, query);
      await results.partial({ node: { id: "1" } });
      await results.whole({ node });
      const changed = await server.settled(client.mutate({ mutation }));
      assert.deepEqual(plain(changed.data), { change: node });
      const events = await server.subscribe(client, gql`subscription { numbers }`).events();
      assert.deepEqual(events, [
        { data: { numbers: 1 }, error: undefined },
        { data: { numbers: 2 }, error: undefined },
      ]);
      assert.ok(requests.every((request) => request.accept === accept));
      assert.deepEqual(
        requests.map(({ type }) => /boundary="?([^";]+)/.exec(type)?.[1]),
        ["-", "-", "graphql"],
      );
    }
  });

  test("introspection has the directives", async () => {
    const { client } = server.client();
    const query = gql`{
      __schema {
        directives {
          name
          locations
          isRepeatable
          args { name defaultValue type { kind name ofType { kind name } } }
        }
      }
    }`;
    const { data } = await server.settled(client.query({ query, fetchPolicy: "no-cache" }));
    const { directives } = plain(data).__schema;
    const scalar = (name) => ({ kind: "SCALAR", name, ofType: null });
    const required = (name) => ({
      kind: "NON_NULL",
      name: null,
      ofType: { kind: "SCALAR", name },
    });
    const condition = { name: "if", defaultValue: "true", type: required("Boolean") };
    const label = { name: "label", defaultValue: null, type: scalar("String") };
    const expected = {
      defer: { locations: ["FRAGMENT_SPREAD", "INLINE_FRAGMENT"], args: [condition, label] },
      stream: {
        locations: ["FIELD"],
        args: [condition, { name: "initialCount", defaultValue: "0", type: required("Int") }, label],
      },
    };
    const byName = (a, b) => (a.name < b.name ? -1 : 1);
    for (const [name, { locations, args }] of Object.entries(expected)) {
      const [found, ...others] = directives.filter((directive) => directive.name === name);
      assert.deepEqual(others, []);
      assert.equal(found.isRepeatable, false);
      assert.deepEqual(found.locations.toSorted(), locations);
      assert.deepEqual(found.args.toSorted(byName), args.toSorted(byName));
    }
  });
}
