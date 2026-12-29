// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What the client gets for a request above a limit, and results that are large or deep and
// below the limits that there are by default.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { TURNS_TO_END, plain } from "../server.js";

const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);

/** Of the paths with a low limit: the query, the code, the limit, and the data without it. */
const ABOVE = [
  {
    path: "/strict",
    query: `{ node(id: 0) { child { child { child { child { id } } } } } }`,
    refused: { code: "QUERY_TOO_DEEP", actual: 6, limit: 5 },
    data: { node: { child: { child: { child: { child: { id: "0" } } } } } },
  },
  {
    path: "/strict",
    query: `{ ${ids(21).map((n) => `a${n}: sum(values: [])`).join(" ")} }`,
    refused: { code: "QUERY_TOO_COMPLEX", actual: 21, limit: 20 },
    data: Object.fromEntries(ids(21).map((n) => [`a${n}`, 0])),
  },
  {
    path: "/limited",
    query: `{ node(id: 1) { say(text: "x", times: 25000) } }`,
    refused: { code: "RESPONSE_TOO_LARGE", limit: 25_000 },
    data: { node: { say: "x".repeat(25_000) } },
  },
];

export function limits(server) {
  const ask = (client, query, variables) =>
    server.settled(
      client.query({ query, variables, fetchPolicy: "no-cache" }).then(
        ({ data }) => plain(data),
        (error) => error,
      ),
      TURNS_TO_END,
    );

  for (const { path, query, variables, refused, data } of ABOVE) {
    test(`a request with ${refused.code}`, async () => {
      const { client } = server.client({ path });
      const error = await ask(client, gql(query), variables);
      assert.ok(CombinedGraphQLErrors.is(error), String(error));
      assert.deepEqual(
        error.errors.map(({ extensions }) => extensions),
        [refused],
      );
      // The client can go on.
      assert.deepEqual(await ask(client, gql`{ sum(values: [1]) }`), { sum: 1 });

      // The same is answered if the server trusts the client.
      const headers = { "x-limits": "safe-max" };
      const { client: trusted } = server.client({ path, headers });
      assert.deepEqual(await ask(trusted, gql(query), variables), data);
    });
  }

  test("a request with TOO_MANY_INPUT_VALUES", async () => {
    // The resolvers hold their arguments while they wait. A text is one value for 64 bytes,
    // and a request may have one for each byte of its query on top of the limit.
    const gate = "held".repeat(500);
    const query = gql`query ($gate: String!) { nodes(count: 6) { slow(gate: $gate) } }`;
    const { client } = server.client({ path: "/strict" });
    const error = await ask(client, query, { gate });
    assert.ok(CombinedGraphQLErrors.is(error), String(error));
    for (const { extensions } of error.errors) {
      assert.deepEqual(extensions, { code: "TOO_MANY_INPUT_VALUES", limit: 10 });
    }
    // None of them waits any more.
    for (const id of ids(6)) await server.untilRunning(`${gate}-${id}`, 0);

    const { client: trusted } = server.client({
      path: "/strict",
      headers: { "x-limits": "safe-max" },
    });
    const answer = ask(trusted, query, { gate });
    for (const id of ids(6)) await server.untilRunning(`${gate}-${id}`, 1);
    await server.open(...ids(6).map((id) => `${gate}-${id}`));
    assert.deepEqual(await answer, { nodes: ids(6).map((id) => ({ slow: `slow ${id}` })) });
  });

  test("a result that is deep", async () => {
    const LEVELS = 28;
    const { client } = server.client();
    const query = `{ node(id: 1) { id ${"child { id ".repeat(LEVELS)} ${"}".repeat(LEVELS)} } }`;
    let found = (await ask(client, gql(query))).node;
    let id = 1;
    for (const _ of ids(LEVELS)) {
      assert.equal(found.id, `${id}`);
      id = Math.imul(id, 10);
      found = found.child;
    }
    assert.deepEqual(found, { id: `${id}` });
  });

  test("a result with 200,000 objects", async () => {
    const { client } = server.client();
    const query = gql`{ nodes(count: 200) { id children(count: 1000) { id } } }`;
    const { nodes } = await ask(client, query);
    assert.equal(nodes.length, 200);
    for (const [index, { id, children }] of nodes.entries()) {
      assert.equal(id, `${index + 1}`);
      assert.equal(children.length, 1_000);
      assert.equal(children[999].id, `${(index + 1) * 10 + 1_000}`);
    }
  });

  test("a result with a text of 8 MB", async () => {
    const { client } = server.client();
    const times = 8 * 1024 * 1024;
    const query = gql`query ($times: Int!) { node(id: 1) { say(text: "x", times: $times) } }`;
    const { node } = await ask(client, query, { times });
    assert.ok(node.say === "x".repeat(times));
  });
}
