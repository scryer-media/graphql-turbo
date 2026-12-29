// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Many parts, and the order in which they come.

import assert from "node:assert/strict";
import { test } from "node:test";

import { gql } from "@apollo/client";

import { payloads, plain } from "../server.js";

const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);

export function order(server) {
  test("loading ends with the last part and not before", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{ nodes(count: 3) { id ... @defer { slow(gate: "order") } } }`,
    );
    const data = (...slow) => ({
      nodes: [1, 2, 3].map((id) => ({
        id: `${id}`,
        ...(slow.includes(id) && { slow: `slow ${id}` }),
      })),
    });
    await results.partial(data());
    await server.open("order-3");
    await results.partial(data(3));
    await server.open("order-1");
    await results.partial(data(3, 1));
    await server.untilRunning("order-2", 1);
    assert.deepEqual(results.waiting, []);
    await server.open("order-2");
    await results.whole(data(1, 2, 3));

    const more = (await payloads(requests[0])).map(({ hasNext }) => hasNext);
    assert.equal(more.at(-1), false);
    assert.ok(more.slice(0, -1).every((hasNext) => hasNext === true));
  });

  test("200 rows, each with a part inside a part", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{
        nodes(count: 200) { id ... @defer { name ... @defer { slow(gate: "deep") } } }
      }`,
    );
    await results.partial({ nodes: ids(200).map((id) => ({ id: `${id}` })) });
    await server.open(...ids(200).map((id) => `deep-${id}`));
    const rest = await results.rest();
    // A row only gets more, and the outer part comes before the inner one.
    let before = ids(200).map(() => 1);
    for (const { data, error } of rest) {
      assert.equal(error, undefined);
      const { nodes } = plain(data);
      const now = nodes.map((node, index) => {
        const { id, name, slow } = node;
        assert.equal(id, `${index + 1}`);
        assert.ok(name === undefined || name === `node ${id}`);
        assert.ok(slow === undefined || (slow === `slow ${id}` && name !== undefined));
        return Object.keys(node).length;
      });
      assert.equal(now.length, 200);
      assert.ok(now.every((fields, index) => fields >= before[index]));
      before = now;
    }
    assert.ok(before.every((fields) => fields === 3));
    assert.equal(rest.at(-1).dataState, "complete");
  });

  test("64,000 lists with @stream, more than a request may leave for later", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    // Those of `@defer` are as many, but the client looks at all others for each of them.
    const results = server.watch(
      client,
      gql`{
        nodes(count: 40) {
          children(count: 40) {
            children(count: 40) { id later: children(count: 1) @stream(initialCount: 0) { id } }
          }
        }
      }`,
      { fetchPolicy: "no-cache" },
    );
    const inTree = ({ nodes }) =>
      nodes.flatMap(({ children }) => children).flatMap(({ children }) => children);
    const { data, error } = (await results.rest()).at(-1);
    assert.equal(error, undefined);
    const all = inTree(data);
    assert.equal(all.length, 64_000);
    for (const { id, later } of all) {
      assert.equal(later.length, 1);
      assert.equal(later[0].id, `${Number(id) * 10 + 1}`);
    }

    // A list that there is no room for has its item at once, and that does not come again.
    const [first, ...rest] = await payloads(requests[0]);
    const now = inTree(first.data).filter(({ later }) => later.length === 1);
    const later = rest.flatMap(({ incremental = [] }) => incremental);
    assert.ok(now.length > 0 && later.length > 0, `${now.length} at once`);
    assert.equal(now.length + later.length, 64_000);
  });

  test("200 parts in the reverse order", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ nodes(count: 200) { id ... @defer { slow(gate: "reverse") } } }`,
    );
    const nodes = ids(200).map((id) => ({ id: `${id}` }));
    await results.partial({ nodes });
    for (let id = 200; id > 1; id--) {
      await server.open(`reverse-${id}`);
      nodes[id - 1].slow = `slow ${id}`;
      await results.partial({ nodes });
    }
    await server.open("reverse-1");
    nodes[0].slow = "slow 1";
    await results.whole({ nodes });
  });

  test("a list of 1,000 items with @stream", async () => {
    const { client } = server.client();
    const results = server.watch(client, gql`{ nodes(count: 1000) @stream(initialCount: 0) { id } }`);
    const nodes = ids(1000).map((id) => ({ id: `${id}` }));
    await results.partial({ nodes: [] }, "complete");
    let length = 0;
    const rest = await results.rest();
    for (const { data, error } of rest) {
      assert.equal(error, undefined);
      const now = plain(data).nodes;
      assert.ok(now.length >= length);
      length = now.length;
      assert.deepEqual(now, nodes.slice(0, length));
    }
    assert.equal(length, 1000);
  });

  test("two queries at once", async () => {
    const { client, requests } = server.client();
    const watch = (id, gate) =>
      server.watch(
        client,
        gql`{ node(id: ${id}) { id ... @defer { a: slow(gate: "${gate}-a") } ... @defer { b: slow(gate: "${gate}-b") } } }`,
      );
    const [one, two] = [watch(1, "left"), watch(2, "right")];
    await one.partial({ node: { id: "1" } });
    await two.partial({ node: { id: "2" } });
    await server.open("right-b-2");
    await two.partial({ node: { id: "2", b: "slow 2" } });
    await one.quiet();
    await server.open("left-a-1");
    await one.partial({ node: { id: "1", a: "slow 1" } });
    await two.quiet();
    await server.open("right-a-2");
    await two.whole({ node: { id: "2", a: "slow 2", b: "slow 2" } });
    await one.quiet();
    await server.open("left-b-1");
    await one.whole({ node: { id: "1", a: "slow 1", b: "slow 1" } });
    await two.quiet();
    assert.equal(requests.length, 2);
  });
}
