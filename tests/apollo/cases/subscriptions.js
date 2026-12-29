// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Subscriptions over HTTP: each event is a part of the answer.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { PARTS } from "../server.js";

const TICKS = gql`subscription ($gate: String!, $to: Int!) { ticks(gate: $gate, to: $to) { id name } }`;
const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);
const event = (id) => ({ data: { ticks: { id: `${id}`, name: `node ${id}` } }, error: undefined });

/** A body that is read only while `isOpen` says so. */
function held(body, isOpen) {
  const reader = body.getReader();
  return new ReadableStream(
    {
      async pull(controller) {
        await isOpen();
        const { done, value } = await reader.read();
        if (done) controller.close();
        else controller.enqueue(value);
      },
      cancel: (reason) => reader.cancel(reason),
    },
    { highWaterMark: 0 },
  );
}

export function subscriptions(server) {
  const ticks = (client, gate, to) =>
    server.subscribe(client, TICKS, { variables: { gate, to } });

  test("events come one by one and in order, and the subscription ends", async () => {
    const { client, requests } = server.client({ keepBodies: true });
    const results = ticks(client, "sub-order", 3);
    await server.untilRunning("sub-order-1", 1);
    assert.equal(await server.running("sub-order"), 1);
    await server.open("sub-order-3");
    await results.quiet();
    await server.open("sub-order-1");
    assert.equal((await results.next()).data.ticks.id, "1");
    await results.quiet();
    await server.open("sub-order-2");
    assert.deepEqual(await results.events(), [event(2), event(3)]);
    await server.untilRunning("sub-order", 0);

    const [request] = requests;
    assert.equal(request.status, 200);
    assert.match(request.type, PARTS);
    assert.match(request.type, /boundary="?graphql/);
    assert.match(await request.answer, /\r\n--graphql--\r\n$/);
    assert.equal(requests.length, 1);
  });

  const messages = (events) =>
    events.map(({ error }) => error?.errors.map(({ message, path }) => ({ message, path })));

  test("an error in an event, and more events after it", async () => {
    const { client } = server.client();
    const query = gql`subscription { ticks(gate: "sub-odd", to: 3) { odd(gate: "sub-odd") } }`;
    await server.open("sub-odd-1", "sub-odd-2", "sub-odd-3");
    const events = await server.subscribe(client, query).events();
    assert.deepEqual(
      events.map(({ data }) => data ?? undefined),
      [{ ticks: { odd: "odd 1" } }, undefined, { ticks: { odd: "odd 3" } }],
    );
    const expected = [{ message: "this is even", path: ["ticks", "odd"] }];
    assert.deepEqual(messages(events), [undefined, expected, undefined]);
    assert.ok(CombinedGraphQLErrors.is(events[1].error));
  });

  test("an error instead of an event, which ends the subscription", async () => {
    const { client } = server.client();
    const query = gql`subscription { uneven(to: 3) }`;
    const events = await server.subscribe(client, query).events();
    assert.deepEqual(
      events.map(({ data }) => data ?? undefined),
      [{ uneven: 1 }, undefined],
    );
    assert.deepEqual(messages(events), [
      undefined,
      [{ message: "this is even", path: ["uneven"] }],
    ]);
  });

  test("a subscription whose resolver fails", async () => {
    const { client } = server.client();
    const events = await server.subscribe(client, gql`subscription { refused }`).events();
    assert.equal(events.length, 1);
    assert.equal(events[0].data ?? undefined, undefined);
    assert.ok(CombinedGraphQLErrors.is(events[0].error));
    assert.equal(events[0].error.errors[0].message, "there are no events");
  });

  test("a subscription that is not valid", async () => {
    const { client } = server.client();
    const events = await server.subscribe(client, gql`subscription { nothing }`).events();
    assert.equal(events.length, 1);
    assert.equal(events[0].data ?? undefined, undefined);
    assert.ok(CombinedGraphQLErrors.is(events[0].error));
    assert.equal(events[0].error.errors[0].extensions.code, "GRAPHQL_VALIDATION_FAILED");
  });

  test("a client that leaves a subscription", { skip: server.unseen }, async () => {
    const { client } = server.client();
    const results = ticks(client, "sub-leave", 5);
    await server.open("sub-leave-1");
    assert.equal((await results.next()).data.ticks.id, "1");
    await server.untilRunning("sub-leave-2", 1);
    results.stop();
    await server.untilRunning("sub-leave", 0);
    await server.untilRunning("sub-leave-2", 0);
    assert.deepEqual(await ticks(client, "sub-leave", 1).events(), [event(1)]);
  });

  test("a client that leaves a subscription before its first event", { skip: server.unseen }, async () => {
    const { client } = server.client();
    const results = ticks(client, "sub-early", 1);
    await server.untilRunning("sub-early", 1);
    results.stop();
    await server.untilRunning("sub-early", 0);
  });

  test("100 subscriptions at once, and a query beside them", async () => {
    const { client } = server.client();
    const all = ids(100).map((n) => ticks(client, `sub-many-${n}`, 3));
    for (const n of ids(100)) await server.untilRunning(`sub-many-${n}`, 1);
    // The last one first, so each has events while others wait.
    for (const id of ids(3)) {
      for (const n of ids(100).reverse()) await server.open(`sub-many-${n}-${id}`);
    }
    const query = gql`{ node(id: 1) { id } }`;
    const { data } = await server.settled(client.query({ query, fetchPolicy: "no-cache" }));
    assert.equal(data.node.id, "1");
    for (const results of all) assert.deepEqual(await results.events(), ids(3).map(event));
    for (const n of ids(100)) await server.untilRunning(`sub-many-${n}`, 0);
  });

  test("the same subscription twice", async () => {
    const { client } = server.client();
    const both = [ticks(client, "sub-same", 2), ticks(client, "sub-same", 2)];
    await server.until("subscription", async () =>
      (await server.running("sub-same")) > 0 ? true : undefined,
    );
    await server.open("sub-same-1", "sub-same-2");
    for (const results of both) assert.deepEqual(await results.events(), [event(1), event(2)]);
    await server.untilRunning("sub-same", 0);
  });

  test("an idle subscription has parts that the client passes over", async () => {
    const { client, requests } = server.client({ path: "/keepalive", keepBodies: true });
    const results = ticks(client, "sub-idle", 2);
    const beats = (count) =>
      server.until("keep-alive part", async () =>
        requests[0]?.received?.split("\r\n\r\n{}\r\n--graphql").length > count ? true : undefined,
      );
    await beats(3);
    await results.quiet();
    await server.open("sub-idle-1");
    assert.equal((await results.next()).data.ticks.id, "1");
    await beats(6);
    await results.quiet();
    await server.open("sub-idle-2");
    assert.deepEqual(await results.events(), [event(2)]);
    const [first] = (await requests[0].answer).split("{}");
    assert.equal(first.trimStart(), "--graphql\r\nContent-Type: application/json\r\n\r\n");
  });

  test("a client that stops reading loses its subscription", async () => {
    let release;
    let gate = Promise.resolve();
    const { client } = server.client({
      path: "/write-timeout",
      through: (body) => held(body, () => gate),
    });
    const results = server.subscribe(client, gql`subscription { flood(gate: "sub-stall") }`);
    assert.equal((await results.next()).data.flood.length, 64 * 1024);
    gate = new Promise((resolve) => (release = resolve));
    await server.untilRunning("sub-stall", 0);
    // It gets what was on the way, and then hears that this was not all.
    release();
    let last;
    do last = await server.until("end", async () => results.waiting.shift());
    while (last.data);
    assert.ok(last.thrown || last.error, JSON.stringify(last));
  });
}
