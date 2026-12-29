// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What is of HTTP/2 alone: many answers on one connection, one that ends before its time,
// and one that nobody reads. The other cases hold over HTTP/2 as well.

import assert from "node:assert/strict";
import { test } from "node:test";

import { gql } from "@apollo/client";
import { BatchHttpLink } from "@apollo/client/link/batch-http";

import { JSON_TYPE, PARTS, plain } from "../server.js";

const SLOW = gql`query ($id: Int!, $gate: String!) { node(id: $id) { slow(gate: $gate) } }`;
const NAME = gql`{ node(id: 1) { id name } }`;
const FOUR_MB = 4 * 1024 * 1024;
const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);

/** The connection stays the one that it was. */
async function sameConnection(server, act) {
  const { session } = server.connection;
  await act();
  assert.equal(server.connection.session, session);
  assert.equal(session.closed, false);
  assert.equal(session.destroyed, false);
  assert.equal(session.alpnProtocol, "h2c");
}

export function http2(server) {
  const slow = (client, gate, id) =>
    client.query({ query: SLOW, variables: { gate, id }, fetchPolicy: "no-cache" });

  test("a batch over HTTP/2", async () => {
    const { client, requests } = server.client({
      link: (options) => new BatchHttpLink({ ...options, batchMax: 3 }),
    });
    await server.open("h2-batch-1", "h2-batch-2", "h2-batch-3");
    const answers = ids(3).map((id) => slow(client, "h2-batch", id));
    for (const id of ids(3)) {
      const { data } = await server.settled(answers[id - 1]);
      assert.deepEqual(plain(data), { node: { slow: `slow ${id}` } });
    }
    assert.equal(requests.length, 1);
    assert.equal(requests[0].body.length, 3);
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("150 queries at once on one connection, answered in another order", () =>
    sameConnection(server, async () => {
      const { client, requests } = server.client();
      const answers = ids(150).map((id) => slow(client, "h2-many", id));
      for (const id of ids(150)) await server.untilRunning(`h2-many-${id}`, 1);
      for (const id of ids(150).reverse()) {
        await server.open(`h2-many-${id}`);
        const { data } = await server.settled(answers[id - 1]);
        assert.deepEqual(plain(data), { node: { slow: `slow ${id}` } });
      }
      assert.equal(requests.length, 150);
    }));

  test("a client that leaves one query of three", { skip: server.unseen }, () =>
    sameConnection(server, async () => {
      const { client } = server.client();
      const [first, second, third] = ids(3).map((id) =>
        server.watch(client, SLOW, { variables: { gate: "h2-leave", id } }),
      );
      for (const id of ids(3)) await server.untilRunning(`h2-leave-${id}`, 1);
      second.stop();
      await server.untilRunning("h2-leave-2", 0);
      await server.open("h2-leave-1", "h2-leave-3");
      await first.whole({ node: { slow: "slow 1" } });
      await third.whole({ node: { slow: "slow 3" } });
    }));

  test("a subscription that nobody reads holds up no other answer", () =>
    sameConnection(server, async () => {
      const unread = () => new ReadableStream({}, { highWaterMark: 0 });
      let body;
      const { client } = server.client({
        through: (answer) => {
          body = answer;
          return unread();
        },
      });
      const query = gql`subscription { flood(gate: "h2-unread") }`;
      server.subscribe(client, query);
      await server.until("answer", async () => (body ? true : undefined));
      const other = server.client().client;
      for (const _ of ids(20)) {
        const answer = other.query({ query: NAME, fetchPolicy: "no-cache" });
        const { data } = await server.settled(answer);
        assert.deepEqual(plain(data), { node: { id: "1", name: "node 1" } });
      }
      assert.equal(await server.running("h2-unread"), 1);
      await body.cancel();
      await server.untilRunning("h2-unread", 0);
    }));

  test("an answer of 4 MB", async () => {
    const { client } = server.client();
    const query = gql`query ($times: Int!) { node(id: 1) { say(text: "x", times: $times) } }`;
    const { data } = await server.settled(client.query({ query, variables: { times: FOUR_MB } }));
    assert.ok(data.node.say === "x".repeat(FOUR_MB));
  });
}

export function http2Parts(server) {
  test("a part of 4 MB", async () => {
    const { client, requests } = server.client();
    const query = gql`query ($times: Int!) {
      node(id: 1) { id ... @defer { slow(gate: "h2-large") say(text: "x", times: $times) } }
    }`;
    const results = server.watch(client, query, { variables: { times: FOUR_MB } });
    await results.partial({ node: { id: "1" } });
    await server.open("h2-large-1");
    const { data, loading } = await results.next();
    assert.equal(loading, false);
    assert.ok(data.node.say === "x".repeat(FOUR_MB));
    assert.match(requests[0].type, PARTS);
  });

  test("a client that leaves an answer in the middle, and another that goes on", { skip: server.unseen }, () =>
    sameConnection(server, async () => {
      const { client } = server.client();
      const query = gql`query ($id: Int!) {
        node(id: $id) { id ... @defer { slow(gate: "h2-middle") } }
      }`;
      const [left, other] = ids(2).map((id) => server.watch(client, query, { variables: { id } }));
      await left.partial({ node: { id: "1" } });
      await other.partial({ node: { id: "2" } });
      await server.untilRunning("h2-middle-1", 1);
      left.stop();
      await server.untilRunning("h2-middle-1", 0);
      assert.equal(await server.running("h2-middle-2"), 1);
      await server.open("h2-middle-2");
      await other.whole({ node: { id: "2", slow: "slow 2" } });
    }));
}
