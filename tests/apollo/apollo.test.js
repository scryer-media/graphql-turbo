// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Whether Apollo Client reads what the server writes for `@defer` and `@stream`.
//
// To run it, from anywhere in the repository, with Node 24 or later:
//
//     cargo xtask apollo
//
// That installs the packages of the lock file in this folder and runs `node --test`,
// which builds and starts the server: `integrations/axum/examples/apollo.rs`.
//
// No test waits for time to pass. A resolver waits at a gate, `{name}-{id of the node}`,
// until the test opens it, so a test decides what the server has and what it has not.
// A name is used by one test only, as a gate stays open.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { after, before, test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";
import { PersistedQueryLink } from "@apollo/client/link/persisted-queries";
import { print, visit } from "graphql";

import { payloads, plain, startServer } from "./server.js";

let server;
before(async () => {
  server = await startServer();
});
after(() => server?.stop());

const PARTS = /^multipart\/mixed/;

function isPartial(result) {
  assert.equal(result.loading, true);
  assert.equal(result.dataState, "streaming");
}

function isWhole(result) {
  assert.equal(result.loading, false);
  assert.equal(result.dataState, "complete");
  assert.equal(result.error, undefined);
}

/** The messages of the errors, which have to be those of GraphQL. */
function messages(error) {
  assert.ok(CombinedGraphQLErrors.is(error), `not an error of GraphQL: ${error}`);
  return error.errors.map(({ message }) => message);
}

test("@defer on an object", async () => {
  const { client, requests } = server.client();
  const results = server.watch(
    client,
    gql`{ node(id: 1) { id ... @defer { name slow(gate: "object") } } }`,
  );

  const first = await results.next();
  isPartial(first);
  assert.deepEqual(plain(first.data), { node: { id: "1" } });
  assert.match(requests[0].type, PARTS);

  await server.open("object-1");
  const last = await results.next();
  isWhole(last);
  assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", slow: "slow 1" } });
  assert.equal(requests.length, 1);
});

test("@defer inside @defer", async () => {
  const { client } = server.client();
  const results = server.watch(
    client,
    gql`{
      node(id: 1) {
        id
        ... @defer {
          slow(gate: "nested")
          child { id ... @defer { slow(gate: "nested") } }
        }
      }
    }`,
  );

  const first = await results.next();
  isPartial(first);
  assert.deepEqual(plain(first.data), { node: { id: "1" } });

  await server.open("nested-1");
  const second = await results.next();
  isPartial(second);
  assert.deepEqual(plain(second.data), {
    node: { id: "1", slow: "slow 1", child: { id: "10" } },
  });

  await server.open("nested-10");
  const last = await results.next();
  isWhole(last);
  assert.deepEqual(plain(last.data), {
    node: { id: "1", slow: "slow 1", child: { id: "10", slow: "slow 10" } },
  });
});

test("@defer inside a list", async () => {
  const { client } = server.client();
  const results = server.watch(
    client,
    gql`{ nodes(count: 2) { id ... @defer { slow(gate: "list") } } }`,
  );

  const first = await results.next();
  isPartial(first);
  assert.deepEqual(plain(first.data), { nodes: [{ id: "1" }, { id: "2" }] });

  // The second is ready before the first.
  await server.open("list-2");
  const second = await results.next();
  isPartial(second);
  assert.deepEqual(plain(second.data), { nodes: [{ id: "1" }, { id: "2", slow: "slow 2" }] });

  await server.open("list-1");
  const last = await results.next();
  isWhole(last);
  assert.deepEqual(plain(last.data), {
    nodes: [
      { id: "1", slow: "slow 1" },
      { id: "2", slow: "slow 2" },
    ],
  });
});

test("labels, of the query and of the client", async () => {
  const { client, requests } = server.client({ keepBodies: true });
  const results = server.watch(
    client,
    gql`{
      node(id: 1) {
        id
        ... @defer(label: "mine") { name }
        ... @defer { slow(gate: "labels") }
      }
    }`,
  );
  await server.open("labels-1");
  const last = (await results.rest()).at(-1);
  isWhole(last);
  assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", slow: "slow 1" } });

  const [{ body, answer, type }] = requests;
  const sent = [];
  visit(gql(body.query), {
    Directive({ name, arguments: [label] }) {
      if (name.value === "defer") sent.push(label?.value.value);
    },
  });
  assert.equal(sent.length, 2);
  assert.ok(sent.includes("mine"));
  assert.ok(sent.every((label) => typeof label === "string"));
  const announced = payloads(await answer, type).flatMap(({ pending = [] }) => pending);
  assert.deepEqual(announced.map(({ label }) => label).sort(), sent.sort());
});

for (const initialCount of [0, 1]) {
  test(`@stream with an initialCount of ${initialCount}`, async () => {
    const { client, requests } = server.client();
    const gate = `stream${initialCount}`;
    for (let id = 1; id <= initialCount; id++) await server.open(`${gate}-${id}`);
    const results = server.watch(
      client,
      gql`{ nodes(count: 3) @stream(initialCount: ${initialCount}) { id slow(gate: "${gate}") } }`,
    );
    const nodes = (count) =>
      Array.from({ length: count }, (_, index) => ({
        id: `${index + 1}`,
        slow: `slow ${index + 1}`,
      }));

    // While items are missing only `loading` says so: the client calls the data
    // "streaming" for `@defer` alone.
    const first = await results.next();
    assert.equal(first.loading, true);
    assert.deepEqual(plain(first.data), { nodes: nodes(initialCount) });
    assert.match(requests[0].type, PARTS);

    for (let id = initialCount + 1; id < 3; id++) {
      await server.open(`${gate}-${id}`);
      const result = await results.next();
      assert.equal(result.loading, true);
      assert.deepEqual(plain(result.data), { nodes: nodes(id) });
    }

    // That the list is at its end can come with the last item or after it.
    await server.open(`${gate}-3`);
    const rest = await results.rest();
    for (const { data } of rest) assert.deepEqual(plain(data), { nodes: nodes(3) });
    isWhole(rest.at(-1));
  });
}

test("@stream with an initialCount of more than the list has", async () => {
  const { client } = server.client();
  const results = server.watch(client, gql`{ nodes(count: 2) @stream(initialCount: 5) { id } }`);
  const last = (await results.rest()).at(-1);
  isWhole(last);
  assert.deepEqual(plain(last.data), { nodes: [{ id: "1" }, { id: "2" }] });
});

test("an error in a part, on a field that can be null", async () => {
  const { client, requests } = server.client();
  const results = server.watch(client, gql`{ node(id: 1) { id ... @defer { name fails } } }`);
  const last = (await results.rest()).at(-1);
  assert.match(requests[0].type, PARTS);
  assert.equal(last.loading, false);
  assert.deepEqual(plain(last.data), { node: { id: "1", name: "node 1", fails: null } });
  assert.deepEqual(messages(last.error), ["this can be null"]);
});

test("an error in a part, on a field that cannot be null", async () => {
  const { client, requests } = server.client();
  const results = server.watch(client, gql`{ node(id: 1) { id ... @defer { name required } } }`);
  const last = (await results.rest()).at(-1);
  assert.match(requests[0].type, PARTS);
  assert.equal(last.loading, false);
  // The part is lost as a whole, and what was there before it stays.
  assert.deepEqual(plain(last.data), { node: { id: "1" } });
  assert.deepEqual(messages(last.error), ["this cannot be null"]);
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
  assert.equal(last.loading, false);
  assert.deepEqual(plain(last.data), {
    node: { id: "1", maybe: null, child: { id: "10", maybe: null } },
  });
  assert.deepEqual(messages(last.error), ["this cannot be null", "this cannot be null"]);
  await server.untilRunning("lost-100", 0);
  await server.untilRunning("lost-1000", 0);
});

test("loading ends with the last part and not before", async () => {
  const { client, requests } = server.client({ keepBodies: true });
  const results = server.watch(
    client,
    gql`{
      nodes(count: 3) { id ... @defer { slow(gate: "order") } }
    }`,
  );
  isPartial(await results.next());
  for (const id of [3, 1]) {
    await server.open(`order-${id}`);
    isPartial(await results.next());
  }
  await server.untilRunning("order-2", 1);
  assert.deepEqual(results.waiting, []);
  await server.open("order-2");
  isWhole(await results.next());

  const [{ answer, type }] = requests;
  const more = payloads(await answer, type).map(({ hasNext }) => hasNext);
  assert.equal(more.at(-1), false);
  assert.ok(more.slice(0, -1).every((hasNext) => hasNext === true));
  assert.deepEqual(results.waiting, []);
});

test("a client that leaves stops what the server does for it", async () => {
  const { client, requests } = server.client();
  const results = server.watch(
    client,
    gql`{ nodes(count: 2) { id ... @defer { slow(gate: "leave") } } }`,
  );
  isPartial(await results.next());
  assert.match(requests[0].type, PARTS);
  await server.untilRunning("leave-1", 1);
  await server.untilRunning("leave-2", 1);

  results.stop();
  await server.untilRunning("leave-1", 0);
  await server.untilRunning("leave-2", 0);
});

test("a query without the directives", async () => {
  const { client, requests } = server.client();
  const results = server.watch(client, gql`{ node(id: 1) { id name } }`);
  const only = await results.next();
  isWhole(only);
  assert.deepEqual(plain(only.data), { node: { id: "1", name: "node 1" } });
  assert.equal(requests[0].status, 200);
  assert.match(requests[0].type, /^application\/(graphql-response\+)?json/);
});

test("a request that is refused", async () => {
  const { client, requests } = server.client();
  const results = server.watch(client, gql`{ node(id: 1) { nothing ... @defer { name } } }`);
  const only = await results.next();
  assert.equal(only.loading, false);
  assert.equal(only.data, undefined);
  const [message, ...others] = messages(only.error);
  assert.match(message, /nothing/);
  assert.deepEqual(others, []);
  assert.doesNotMatch(requests[0].type, PARTS);
});

test("the parts share the limit for a response", async () => {
  // Each part is under the limit of 15,000 bytes, and both together are over it.
  const { client } = server.client({ path: "/limited" });
  const results = server.watch(client, gql`{ nodes(count: 2) { id ... @defer { long } } }`);
  const last = (await results.rest()).at(-1);
  assert.equal(messages(last.error).length, 1);
  assert.equal(last.error.errors[0].extensions.code, "RESPONSE_TOO_LARGE");
  assert.deepEqual(plain(last.data), {
    nodes: [{ id: "1", long: "x".repeat(10_000) }, { id: "2" }],
  });
});

test("a subscription that is sent as a hash", async () => {
  const sha256 = (text) => createHash("sha256").update(text).digest("hex");
  const query = gql`subscription { numbers }`;
  // The first client finds that the server does not know the hash and sends the text.
  // For the second one the hash is enough.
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

test("a wait for what does not come fails", async () => {
  const { client } = server.client();
  const results = server.watch(client, gql`{ node(id: 1) { id ... @defer { slow(gate: "shut") } } }`);
  isPartial(await results.next());
  await assert.rejects(results.next(), /there is still no next result/);
  results.stop();
});
