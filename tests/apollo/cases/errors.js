// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What the client has when something fails.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { JSON_TYPE, PARTS, payloads, plain } from "../server.js";

/** The errors, which have to be those of GraphQL. */
function errorsOf({ error }) {
  assert.ok(CombinedGraphQLErrors.is(error), `not an error of GraphQL: ${error}`);
  return error.errors;
}

const messages = (result) => errorsOf(result).map(({ message }) => message);
const codes = (result) => errorsOf(result).map(({ extensions }) => extensions?.code);

export function errors(server) {
  test("a server that puts an error in place of the first response", async () => {
    const { client, requests } = server.client({ path: "/withheld", keepBodies: true });
    const query = gql`{ node(id: 1) { id ... @defer { name slow(gate: "withheld") } } }`;
    const [only, ...others] = await server.watch(client, query).rest();
    assert.deepEqual(others, []);
    assert.equal(only.data, null);
    assert.deepEqual(messages(only), ["withheld"]);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].status, 200);
    assert.match(requests[0].type, JSON_TYPE);
    assert.deepEqual(await payloads(requests[0]), [
      { errors: [{ message: "withheld" }], data: null },
    ]);
    // Nothing is resolved for later.
    assert.equal(await server.running("withheld-1"), 0);
  });

  test("an error in a part, on a field that can be null", async () => {
    const { client, requests } = server.client();
    const results = server.watch(client, gql`{ node(id: 1) { id ... @defer { name fails } } }`);
    await results.partial({ node: { id: "1" } });
    assert.match(requests[0].type, PARTS);
    const [last, ...others] = await results.rest();
    // The error and the data of the part come together.
    assert.deepEqual(others, []);
    assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", fails: null } });
    assert.deepEqual(messages(last), ["this can be null"]);
    assert.deepEqual(errorsOf(last)[0].path, ["node", "fails"]);
  });

  test("an error in a part, on a field that cannot be null", async () => {
    const { client } = server.client();
    const results = server.watch(client, gql`{ node(id: 1) { id ... @defer { name required } } }`);
    await results.partial({ node: { id: "1" } });
    const last = (await results.rest()).at(-1);
    // The part is lost as a whole, and what was there before it stays.
    assert.deepEqual(plain(last.data), { node: { id: "1" } });
    assert.deepEqual(messages(last), ["this cannot be null"]);
  });

  test("an error far below the root of a part, up to that root", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { name child { id child { id required } } } } }`,
    );
    await results.partial({ node: { id: "1" } });
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { node: { id: "1" } });
    assert.deepEqual(messages(last), ["this cannot be null"]);
    assert.deepEqual(errorsOf(last)[0].path, ["node", "child", "child", "required"]);
  });

  test("an error in a part, up to a field in it that can be null", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { name maybe { id required } } } }`,
    );
    await results.partial({ node: { id: "1" } });
    const [last, ...others] = await results.rest();
    assert.deepEqual(others, []);
    assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", maybe: null } });
    assert.deepEqual(messages(last), ["this cannot be null"]);
  });

  test("a part under a parent that became null", async () => {
    const { client } = server.client();
    // The gates stay closed: nothing waits for a part that has no place to go to.
    const results = server.watch(
      client,
      gql`{
        node(id: 1) {
          id
          maybe { id required ... @defer { slow(gate: "lost") } }
          ... @defer {
            child { id maybe { id required ... @defer { slow(gate: "lost") } } }
          }
        }
      }`,
    );
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), {
      node: { id: "1", maybe: null, child: { id: "10", maybe: null } },
    });
    assert.deepEqual(messages(last), ["this cannot be null", "this cannot be null"]);
    await server.untilRunning("lost-100", 0);
    await server.untilRunning("lost-1000", 0);
  });

  test("an error in the middle of a @stream, on an item that can be null", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ maybes(count: 3) @stream(initialCount: 0) { id odd(gate: "middle") } }`,
    );
    const item = (id) => ({ id: `${id}`, odd: `odd ${id}` });
    await results.partial({ maybes: [] }, "complete");
    await server.open("middle-1");
    await results.partial({ maybes: [item(1)] }, "complete");
    await server.open("middle-2");
    const second = await results.next();
    assert.deepEqual(plain(second.data), { maybes: [item(1), null] });
    assert.deepEqual(messages(second), ["this is even"]);
    assert.equal(second.loading, true);
    await server.open("middle-3");
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { maybes: [item(1), null, item(3)] });
    assert.deepEqual(messages(last), ["this is even"]);
  });

  test("an error in the middle of a @stream, on an item that cannot be null", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ nodes(count: 3) @stream(initialCount: 0) { id odd(gate: "stop") } }`,
    );
    const first = { id: "1", odd: "odd 1" };
    await results.partial({ nodes: [] }, "complete");
    await server.open("stop-1");
    await results.partial({ nodes: [first] }, "complete");
    await server.open("stop-2");
    // The list ends there, and does not wait for the third.
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { nodes: [first] });
    assert.deepEqual(messages(last), ["this is even"]);
    await server.untilRunning("stop-3", 0);
  });

  for (const [what, query] of [
    ["a field that is not there", `{ node(id: 1) { nothing ... @defer { name } } }`],
    [
      "a label that is there twice",
      `{ node(id: 1) { ... @defer(label: "a") { name } ... @defer(label: "a") { id } } }`,
    ],
    ["@stream on what is no list", `{ node(id: 1) @stream(initialCount: 0) { id } }`],
    ["an initialCount below zero", `{ nodes(count: 2) @stream(initialCount: -1) { id } }`],
    [
      "a label that is too long",
      `{ node(id: 1) { id ... @defer(label: "${"l".repeat(1025)}") { name } } }`,
    ],
  ]) {
    test(`a request that is refused: ${what}`, async () => {
      const { client, requests } = server.client();
      const results = server.watch(client, gql(query));
      const [only, ...others] = await results.rest();
      assert.deepEqual(others, []);
      assert.equal(only.data, undefined);
      assert.equal(messages(only).length, 1);
      assert.equal(requests.length, 1);
      assert.doesNotMatch(requests[0].type, PARTS);
    });
  }

  test("a label that is as long as it may be", async () => {
    const { client } = server.client();
    const label = "l".repeat(1024);
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer(label: "${label}") { name } } }`,
    );
    await results.partial({ node: { id: "1" } });
    await results.whole({ node: { id: "1", name: "node 1" } });
  });

  test("an item of a @stream that fails before those ahead of it are there", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ nodes(count: 3) @stream(initialCount: 0) { id odd(gate: "ahead") } }`,
    );
    const first = { id: "1", odd: "odd 1" };
    await results.partial({ nodes: [] }, "complete");
    await server.untilRunning("ahead-1", 1);
    await server.open("ahead-2");
    await server.untilRunning("ahead-2", 0);
    await server.open("ahead-1");
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { nodes: [first] });
    assert.deepEqual(messages(last), ["this is even"]);
  });

  test("the error of an item of a @stream comes with that item and not before", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{ maybes(count: 4) @stream(initialCount: 0) { id odd(gate: "sooner") } }`,
    );
    const item = (id) => ({ id: `${id}`, odd: `odd ${id}` });
    await results.partial({ maybes: [] }, "complete");
    // The last one fails while none of those ahead of it are there.
    await server.untilRunning("sooner-4", 1);
    await server.open("sooner-4");
    await server.untilRunning("sooner-4", 0);
    await server.open("sooner-1");
    await results.partial({ maybes: [item(1)] }, "complete");
    await server.open("sooner-2");
    const second = await results.next();
    assert.deepEqual(plain(second.data), { maybes: [item(1), null] });
    assert.deepEqual(errorsOf(second).map(({ path }) => path), [["maybes", 1, "odd"]]);
    assert.equal(second.loading, true);
    await server.open("sooner-3");
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { maybes: [item(1), null, item(3), null] });
    assert.deepEqual(
      errorsOf(last).map(({ path }) => path),
      [["maybes", 1, "odd"], ["maybes", 3, "odd"]],
    );

    // Each payload has the errors of its own items only.
    let sent = 0;
    for (const { incremental = [] } of await payloads(requests[0])) {
      for (const { items, errors = [] } of incremental) {
        const failed = items.flatMap((it, index) => (it === null ? [sent + index] : []));
        assert.deepEqual(errors.map(({ path }) => path[1]), failed);
        sent += items.length;
      }
    }
    assert.equal(sent, 4);
  });

  test("the third of five parts goes beyond the limit for a response", async () => {
    // Each part has 10,000 bytes and more, and all together may have 25,000.
    const { client } = server.client({ path: "/limited" });
    const results = server.watch(
      client,
      gql`{ nodes(count: 5) { id ... @defer { long(gate: "limit") } } }`,
    );
    const nodes = [1, 2, 3, 4, 5].map((id) => ({ id: `${id}` }));
    await results.partial({ nodes });
    for (const id of [1, 2]) {
      await server.open(`limit-${id}`);
      nodes[id - 1].long = "x".repeat(10_000);
      await results.partial({ nodes });
    }
    await server.open("limit-3", "limit-4", "limit-5");
    const last = (await results.rest()).at(-1);
    assert.deepEqual(plain(last.data), { nodes });
    assert.ok(codes(last).length >= 1);
    assert.ok(codes(last).every((code) => code === "RESPONSE_TOO_LARGE"));
  });
}
