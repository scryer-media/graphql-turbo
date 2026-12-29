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

import { JSON_TYPE, PARTS, plain } from "../server.js";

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
