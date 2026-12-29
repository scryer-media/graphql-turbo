// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The forms that `@defer` and `@stream` have in a query.

import assert from "node:assert/strict";
import { test } from "node:test";

import { gql } from "@apollo/client";
import { visit } from "graphql";

import { JSON_TYPE, PARTS, payloads, plain } from "../server.js";

/** The data that came in parts, without the names of types. */
async function delivered(request) {
  const all = await payloads(request);
  const parts = all.flatMap(({ incremental = [] }) => incremental);
  return parts.map(({ data, items }) => {
    const { __typename, ...rest } = data ?? { items };
    return rest;
  });
}

async function pending(request) {
  return (await payloads(request)).flatMap(({ pending = [] }) => pending);
}

export function forms(server) {
  test("@defer on an object", async () => {
    const { client, requests } = server.client();
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { name slow(gate: "object") } } }`,
    );
    await results.partial({ node: { id: "1" } });
    assert.match(requests[0].type, PARTS);
    await server.open("object-1");
    await results.whole({ node: { id: "1", name: "node 1", slow: "slow 1" } });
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
    await results.partial({ node: { id: "1" } });
    await server.open("nested-1");
    await results.partial({ node: { id: "1", slow: "slow 1", child: { id: "10" } } });
    await server.open("nested-10");
    await results.whole({
      node: { id: "1", slow: "slow 1", child: { id: "10", slow: "slow 10" } },
    });
  });

  test("@defer inside a list", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{ nodes(count: 2) { id ... @defer { slow(gate: "list") } } }`,
    );
    await results.partial({ nodes: [{ id: "1" }, { id: "2" }] });
    // The second is ready before the first.
    await server.open("list-2");
    await results.partial({ nodes: [{ id: "1" }, { id: "2", slow: "slow 2" }] });
    await server.open("list-1");
    await results.whole({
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
    await results.partial({ node: { id: "1" } });
    await results.partial({ node: { id: "1", name: "node 1" } });
    await server.open("labels-1");
    await results.whole({ node: { id: "1", name: "node 1", slow: "slow 1" } });

    const sent = [];
    visit(gql(requests[0].body.query), {
      Directive({ name, arguments: [label] }) {
        if (name.value === "defer") sent.push(label?.value.value);
      },
    });
    assert.equal(sent.length, 2);
    assert.ok(sent.includes("mine"));
    assert.ok(sent.every((label) => typeof label === "string"));
    const labels = (await pending(requests[0])).map(({ label }) => label);
    assert.deepEqual(labels.sort(), sent.sort());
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
      await results.partial({ nodes: nodes(initialCount) }, "complete");
      assert.match(requests[0].type, PARTS);
      for (let id = initialCount + 1; id < 3; id++) {
        await server.open(`${gate}-${id}`);
        await results.partial({ nodes: nodes(id) }, "complete");
      }
      await server.open(`${gate}-3`);
      await results.wholeList({ nodes: nodes(3) });
    });
  }

  test("@stream with an initialCount of more than the list has", async () => {
    const { client, requests } = server.client();
    const results = server.watch(client, gql`{ nodes(count: 2) @stream(initialCount: 5) { id } }`);
    await results.wholeList({ nodes: [{ id: "1" }, { id: "2" }] });
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("@defer and @stream that are off", async () => {
    const nodes = { nodes: [{ id: "1" }, { id: "2" }] };
    const node = { node: { id: "1", name: "node 1" } };
    const off = [
      [gql`{ node(id: 1) { id ... @defer(if: false) { name } } }`, node],
      [gql`query ($on: Boolean!) { node(id: 1) { id ... @defer(if: $on) { name } } }`, node],
      [gql`{ nodes(count: 2) @stream(if: false, initialCount: 0) { id } }`, nodes],
      [
        gql`query ($on: Boolean!) { nodes(count: 2) @stream(if: $on, initialCount: 0) { id } }`,
        nodes,
      ],
    ];
    for (const [query, data] of off) {
      const { client, requests } = server.client({ keepBodies: true });
      const results = server.watch(client, query, { variables: { on: false } });
      await results.whole(data);
      assert.match(requests[0].type, JSON_TYPE);
      const [only, ...others] = await payloads(requests[0]);
      assert.deepEqual(Object.keys(only), ["data"]);
      assert.deepEqual(others, []);
    }
  });

  test("@defer and @stream that a variable turns on", async () => {
    const { client } = server.client();
    const variables = { on: true };
    const deferred = server.watch(
      client,
      gql`query ($on: Boolean!) { node(id: 1) { id ... @defer(if: $on) { slow(gate: "on") } } }`,
      { variables },
    );
    await deferred.partial({ node: { id: "1" } });
    await server.open("on-1");
    await deferred.whole({ node: { id: "1", slow: "slow 1" } });

    const streamed = server.watch(
      client,
      gql`query ($on: Boolean!) {
        nodes(count: 1) @stream(if: $on, initialCount: 0) { id slow(gate: "on-list") }
      }`,
      { variables },
    );
    await streamed.partial({ nodes: [] }, "complete");
    await server.open("on-list-1");
    await streamed.wholeList({ nodes: [{ id: "1", slow: "slow 1" }] });
  });

  for (const [kind, field, common] of [
    ["an interface", "things", "id name"],
    ["a union", "items", "... on Node { id name } ... on Book { id name }"],
  ]) {
    test(`@defer for one type of ${kind}`, async () => {
      const { client, requests } = server.client({ keepBodies: true });
      const results = server.watch(
        client,
        gql`{ ${field}(count: 4) { ${common} ... on Book @defer { slow(gate: "${field}") } } }`,
      );
      const data = (...slow) => ({
        [field]: [1, 2, 3, 4].map((id) => ({
          id: `${id}`,
          name: `${id % 2 ? "node" : "book"} ${id}`,
          ...(slow.includes(id) && { slow: `slow ${id}` }),
        })),
      });
      await results.partial(data());
      await server.open(`${field}-4`);
      await results.partial(data(4));
      await server.open(`${field}-2`);
      await results.whole(data(2, 4));
      const paths = (await pending(requests[0])).map(({ path }) => path);
      assert.deepEqual(paths, [
        [field, 1],
        [field, 3],
      ]);
    });
  }

  test("a named fragment with @defer", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`
        query { node(id: 1) { id ...Late @defer } }
        fragment Late on Node { name slow(gate: "named") }
      `,
    );
    await results.partial({ node: { id: "1" } });
    await server.open("named-1");
    await results.whole({ node: { id: "1", name: "node 1", slow: "slow 1" } });
  });

  test("a fragment that is there with @defer and without", async () => {
    for (const [gate, spreads] of [
      ["twice", "...twice @defer ...twice"],
      ["turned", "...turned ...turned @defer"],
    ]) {
      const { client, requests } = server.client({ keepBodies: true });
      const results = server.watch(
        client,
        gql`
          query { node(id: 1) { id ${spreads} } }
          fragment ${gate} on Node { name slow(gate: "${gate}") }
        `,
      );
      // It is not deferred, so there is nothing before all of it is there.
      await server.untilRunning(`${gate}-1`, 1);
      assert.deepEqual(results.waiting, []);
      await server.open(`${gate}-1`);
      await results.whole({ node: { id: "1", name: "node 1", slow: "slow 1" } });
      assert.deepEqual(await delivered(requests[0]), []);
    }
  });

  test("a field that is outside of a deferred fragment and inside", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{
        node(id: 1) {
          name
          child { id }
          ... @defer { name slow(gate: "outside") child { id name } }
        }
      }`,
    );
    await results.partial({ node: { name: "node 1", child: { id: "10" } } });
    await server.open("outside-1");
    await results.whole({
      node: { name: "node 1", child: { id: "10", name: "node 10" }, slow: "slow 1" },
    });
    // What was there before does not come again.
    const parts = await delivered(requests[0]);
    const text = JSON.stringify(parts);
    assert.equal(text.includes('"node 1"'), false, text);
    assert.equal(text.includes('"id"'), false, text);
  });

  test("@defer inside @defer with a field of the outer one", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{
        node(id: 1) {
          id
          ... @defer {
            name
            first: slow(gate: "repeat-a")
            ... @defer { id name second: slow(gate: "repeat-b") }
          }
        }
      }`,
    );
    await results.partial({ node: { id: "1" } });
    await server.open("repeat-a-1");
    await results.partial({ node: { id: "1", name: "node 1", first: "slow 1" } });
    await server.open("repeat-b-1");
    await results.whole({
      node: { id: "1", name: "node 1", first: "slow 1", second: "slow 1" },
    });
    assert.deepEqual(await delivered(requests[0]), [
      { name: "node 1", first: "slow 1" },
      { second: "slow 1" },
    ]);
  });

  test("a field of two fragments with @defer, which is resolved and sent once", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{
        node(id: 1) { id }
        ... @defer { shared: count(name: "shared") node(id: 1) { one: slow(gate: "shared-a") } }
        ... @defer { shared: count(name: "shared") node(id: 1) { two: slow(gate: "shared-b") } }
      }`,
    );
    await results.partial({ node: { id: "1" } });
    await server.open("shared-b-1");
    await results.partial({ node: { id: "1", two: "slow 1" }, shared: 1 });
    await server.open("shared-a-1");
    await results.whole({ node: { id: "1", one: "slow 1", two: "slow 1" }, shared: 1 });
    const parts = await delivered(requests[0]);
    assert.equal(parts.filter((data) => "shared" in data).length, 1);
    const again = client.query({
      query: gql`{ again: count(name: "shared") }`,
      fetchPolicy: "network-only",
    });
    assert.equal((await server.settled(again)).data.again, 2);
  });

  test("a deferred part of objects that are there", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{
        nodes(count: 2) { id child { id } }
        ... @defer { nodes(count: 2) { slow(gate: "there") child { name } } }
      }`,
    );
    const node = (id, slow, name) => ({ id: `${id}`, ...slow, child: { id: `${id * 10}`, ...name } });
    await results.partial({ nodes: [node(1), node(2)] });
    await server.open("there-2", "there-1");
    const whole = (id) => node(id, { slow: `slow ${id}` }, { name: `node ${id * 10}` });
    await results.whole({ nodes: [whole(1), whole(2)] });
    const all = await payloads(requests[0]);
    assert.deepEqual(all[0].pending, [{ id: "0", path: [], label: all[0].pending[0].label }]);
    const paths = all.flatMap(({ incremental = [] }) => incremental.map(({ subPath }) => subPath));
    // The client asks for the type of the query as well, which is where the fragment is.
    assert.deepEqual(paths.map((path = []) => path.join(".")).sort(), [
      "",
      "nodes.0",
      "nodes.0.child",
      "nodes.1",
      "nodes.1.child",
    ]);
  });

  test("20 parts in each other, of which 16 come one by one", async () => {
    const LEVELS = 20;
    const inner = "... @defer { name child { id ".repeat(LEVELS);
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql(`{ node(id: 1) { id ${inner} ${"} }".repeat(LEVELS)} } }`),
    );
    const { data, error, dataState } = (await results.rest()).at(-1);
    assert.equal(error, undefined);
    assert.equal(dataState, "complete");
    let { node } = plain(data);
    let id = 1;
    for (let level = 0; level < LEVELS; level++) {
      assert.deepEqual([node.id, node.name], [`${id}`, `node ${id}`]);
      id = Math.imul(id, 10);
      node = node.child;
    }
    assert.deepEqual(node, { id: `${id}` });

    // What is deeper comes with the last of them.
    const parts = await delivered(requests[0]);
    assert.equal(parts.length, 16);
    const names = parts.map((data) => JSON.stringify(data).split('"name"').length - 1);
    assert.deepEqual(names, [...Array(15).fill(1), LEVELS - 15]);
  });

  test("20 parts in each other, all of one object", async () => {
    const levels = Array.from({ length: 20 }, (_, index) => `level${index + 1}`);
    const query = levels.reduceRight((inner, name) => `... @defer { ${name}: name ${inner} }`, "");
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(client, gql(`{ node(id: 1) { id ${query} } }`));
    const { data, error, dataState } = (await results.rest()).at(-1);
    assert.equal(error, undefined);
    assert.equal(dataState, "complete");
    const names = Object.fromEntries(levels.map((name) => [name, "node 1"]));
    assert.deepEqual(plain(data), { node: { id: "1", ...names } });

    // What is deeper than 16 comes with the last of them here as well.
    assert.match(requests[0].type, PARTS);
    const parts = await delivered(requests[0]);
    assert.deepEqual(parts.map(Object.keys), [
      ...levels.slice(0, 15).map((name) => [name]),
      levels.slice(15),
    ]);
  });

  test("@stream inside @defer", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{
        node(id: 1) {
          id
          ... @defer {
            slow(gate: "within")
            children(count: 3) @stream(initialCount: 1) { id slow(gate: "within") }
          }
        }
      }`,
    );
    await results.partial({ node: { id: "1" } });
    await server.open("within-11", "within-1");
    const node = (count) => ({
      node: {
        id: "1",
        slow: "slow 1",
        children: [11, 12, 13].slice(0, count).map((id) => ({ id: `${id}`, slow: `slow ${id}` })),
      },
    });
    await results.partial(node(1), "complete");
    await server.open("within-12");
    await results.partial(node(2), "complete");
    await server.open("within-13");
    await results.wholeList(node(3));
  });

  test("@defer inside the items of a @stream", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{
        nodes(count: 2) @stream(initialCount: 0) {
          id
          early: slow(gate: "early")
          ... @defer { late: slow(gate: "late") }
        }
      }`,
    );
    const early = (id) => ({ id: `${id}`, early: `slow ${id}` });
    const all = (id) => ({ ...early(id), late: `slow ${id}` });
    await results.partial({ nodes: [] }, "complete");
    await server.open("early-1");
    await results.partial({ nodes: [early(1)] });
    await server.open("late-1");
    await results.partial({ nodes: [all(1)] }, "complete");
    await server.open("early-2");
    await results.partial({ nodes: [all(1), early(2)] });
    await server.open("late-2");
    await results.wholeList({ nodes: [all(1), all(2)] });
  });

  const child = (id) => ({ id: `${id}`, slow: `slow ${id}` });
  const parents = (...lists) => ({
    nodes: lists.map((ids, index) => ({ id: `${index + 1}`, children: ids.map(child) })),
  });

  test("@stream inside the items of another @stream", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = server.watch(
      client,
      gql`{
        nodes(count: 2) @stream(initialCount: 1) {
          id
          children(count: 3) @stream(initialCount: 1) { id slow(gate: "inner") }
        }
      }`,
    );
    const order = [11, 21, 12, 22, 13, 23];
    for (const id of order.slice(0, -1)) {
      await server.open(`inner-${id}`);
      assert.equal((await results.next()).loading, true);
    }
    await server.open(`inner-${order.at(-1)}`);
    const last = (await results.rest()).at(-1);

    // The server sends each item once, in the list that it told of.
    const all = await payloads(requests[0]);
    const lists = {};
    const paths = {};
    const put = (path, items) => {
      for (const { id, children } of items) {
        const list = (lists[path] ??= []);
        if (children) put(`${path}.${list.length}.children`, children);
        list.push(id);
      }
    };
    put("nodes", all[0].data.nodes);
    for (const { pending = [], incremental = [] } of all) {
      for (const { id, path } of pending) paths[id] = path.join(".");
      for (const { id, items } of incremental) {
        // An item is there before anything of the list in it.
        const [, parent] = paths[id].match(/^nodes\.(\d+)\.children$/) ?? [];
        assert.ok(parent === undefined || Number(parent) < lists.nodes.length, paths[id]);
        put(paths[id], items);
      }
    }
    assert.deepEqual(lists, {
      nodes: ["1", "2"],
      "nodes.0.children": ["11", "12", "13"],
      "nodes.1.children": ["21", "22", "23"],
    });
    assert.equal(all.at(-1).hasNext, false);

    // The client finds the place of an item only in lists that came with `data`. It loses the
    // others without a word. Once it does not, the book has to be corrected.
    assert.equal(last.error, undefined);
    assert.equal(last.dataState, "complete");
    assert.deepEqual(plain(last.data), parents([11, 12, 13], []));
  });

  test("@stream inside @defer inside the items of another @stream", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{
        nodes(count: 2) @stream(initialCount: 1) {
          id
          ... @defer { children(count: 3) @stream(initialCount: 1) { id slow(gate: "between") } }
        }
      }`,
    );
    for (const id of [11, 21, 12, 22, 13, 23]) await server.open(`between-${id}`);
    const { data, error, dataState } = (await results.rest()).at(-1);
    assert.equal(error, undefined);
    assert.equal(dataState, "complete");
    assert.deepEqual(plain(data), parents([11, 12, 13], [21, 22, 23]));
  });

  test("two lists with @stream beside each other", async () => {
    const { client } = server.client();
    const results = server.watch(
      client,
      gql`{
        one: nodes(count: 2) @stream(initialCount: 0) { id one: slow(gate: "one") }
        two: nodes(count: 3) @stream(initialCount: 0) { id two: slow(gate: "two") }
      }`,
    );
    const items = (name, count) =>
      [1, 2, 3].slice(0, count).map((id) => ({ id: `${id}`, [name]: `slow ${id}` }));
    const data = (one, two) => ({ one: items("one", one), two: items("two", two) });
    await results.partial(data(0, 0), "complete");
    for (const [gate, one, two] of [
      ["two-1", 0, 1],
      ["one-1", 1, 1],
      ["two-2", 1, 2],
    ]) {
      await server.open(gate);
      await results.partial(data(one, two), "complete");
    }
    await server.open("two-3");
    // That this list is at its end can come after its last item.
    await results.partial(data(1, 3), "complete");
    await server.open("one-2");
    let last;
    do {
      last = await results.next();
      if (last.loading) assert.ok(last.data.one.length <= 2 && last.data.two.length === 3);
    } while (last.loading);
    results.waiting.unshift(last);
    await results.whole(data(2, 3));
  });

  test("aliases, conditions and variables with a deferred part", async () => {
    const { client, requests } = server.client();
    const results = server.watch(
      client,
      gql`query ($gate: String!, $yes: Boolean!, $no: Boolean!) {
        node(id: 1) {
          me: id
          ... @defer @include(if: $no) { no: name }
          ... @defer @skip(if: $yes) { neither: name }
          ... @defer @include(if: $yes) { called: name late: slow(gate: $gate) }
          ... @defer { left: name @skip(if: $yes) other: slow(gate: "alias-b") }
        }
      }`,
      { variables: { gate: "alias-a", yes: true, no: false } },
    );
    await results.partial({ node: { me: "1" } });
    await server.open("alias-b-1");
    await results.partial({ node: { me: "1", other: "slow 1" } });
    await server.open("alias-a-1");
    await results.whole({
      node: { me: "1", called: "node 1", late: "slow 1", other: "slow 1" },
    });
    assert.equal(requests.length, 1);
  });

  test("@defer on the payload of a mutation", async () => {
    const { client, requests } = server.client();
    const [seen, updates] = [[], []];
    const promise = client.mutate({
      mutation: gql`mutation { change(id: 5) { id ... @defer { slow(gate: "change") } } }`,
      // Of all that can be given here, only this is called for each payload.
      refetchQueries: ({ data, dataState }) => {
        seen.push({ data: structuredClone(data), dataState });
        return [];
      },
      update: (_, { data }) => updates.push(structuredClone(data)),
    });
    const change = (rest) => ({ change: { __typename: "Node", id: "5", ...rest } });
    const next = () => server.until("payload", async () => seen.shift());
    assert.deepEqual(await next(), { data: change({}), dataState: "streaming" });
    assert.match(requests[0].type, PARTS);
    await server.untilRunning("change-5", 1);
    assert.deepEqual(seen, []);
    await server.open("change-5");
    const whole = change({ slow: "slow 5" });
    assert.deepEqual(await next(), { data: whole, dataState: "complete" });
    const { data, error } = await server.settled(promise);
    assert.deepEqual(structuredClone(data), whole);
    assert.equal(error, undefined);
    assert.deepEqual(seen, []);
    assert.deepEqual(updates, [whole]);
  });

  test("a query without the directives", async () => {
    const { client, requests } = server.client();
    const results = server.watch(client, gql`{ node(id: 1) { id name } }`);
    await results.whole({ node: { id: "1", name: "node 1" } });
    assert.equal(requests[0].status, 200);
    assert.match(requests[0].type, JSON_TYPE);
  });
}
