// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Operations over WebSockets, with the link of Apollo Client for the package `graphql-ws`.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { Proxy } from "../proxy.js";
import { TURNS_TO_END, plain } from "../server.js";

const TICKS = gql`subscription ($gate: String!, $to: Int!) { ticks(gate: $gate, to: $to) { id name } }`;
const WHO = gql`{ who }`;
const NODE = gql`{ node(id: 1) { id name } }`;
const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);
const event = (id) => ({ data: { ticks: { id: `${id}`, name: `node ${id}` } }, error: undefined });
const types = (messages) => messages.map(({ type }) => type);

export function webSockets(server) {
  // Two that are the same are two operations.
  const context = { queryDeduplication: false };
  const ticks = (client, gate, to) =>
    server.subscribe(client, TICKS, { variables: { gate, to }, context });
  const query = async (client, query, turns) => {
    const { data } = await server.settled(client.query({ query, fetchPolicy: "no-cache" }), turns);
    return plain(data);
  };
  const closed = (socket) => server.until("end of the socket", async () => socket.closed, TURNS_TO_END);
  /** The code of the one error that a subscription ends with. */
  const refusal = async (results) => {
    const events = await results.events();
    assert.equal(events.length, 1);
    assert.ok(CombinedGraphQLErrors.is(events[0].error), String(events[0].error));
    return events[0].error.errors.map(({ extensions, message }) => extensions?.code ?? message);
  };
  /** The error that a subscription ends with when its socket does. */
  const failure = async (results) => {
    const last = await server.until("error", async () => results.waiting.shift(), TURNS_TO_END);
    return String(last.thrown ?? last.error);
  };

  test("the messages of one subscription", async () => {
    const { client, sockets } = server.socketClient();
    const results = ticks(client, "ws-order", 2);
    await server.untilRunning("ws-order-1", 1);
    await server.open("ws-order-1");
    assert.equal((await results.next()).data.ticks.id, "1");
    await results.quiet();
    await server.open("ws-order-2");
    assert.deepEqual(await results.events(), [event(2)]);

    const [socket] = sockets;
    assert.equal(socket.protocol, "graphql-transport-ws");
    assert.deepEqual(types(socket.sent), ["connection_init", "subscribe"]);
    assert.deepEqual(types(socket.received), ["connection_ack", "next", "next", "complete"]);
    const { id } = socket.sent[1];
    for (const message of socket.received.slice(1)) assert.equal(message.id, id);
    // The client closes a socket that has no operation.
    assert.equal(await closed(socket), 1000);
    await server.untilRunning("ws-order", 0);
    assert.equal(sockets.length, 1);
  });

  test("what the client says at the start is there for its resolvers", async () => {
    const { client, sockets } = server.socketClient({ connectionParams: { name: "Ada" } });
    assert.deepEqual(await query(client, WHO), { who: "Ada" });
    assert.deepEqual(sockets[0].sent[0], { type: "connection_init", payload: { name: "Ada" } });
    assert.deepEqual(await query(server.socketClient().client, WHO), { who: null });
  });

  test("a client that is refused at the start", async () => {
    const options = { connectionParams: { refuse: true }, retryAttempts: 0 };
    const { client, sockets } = server.socketClient(options);
    assert.match(await failure(ticks(client, "ws-refused", 1)), /Socket closed with event 4403/);
    assert.equal(sockets[0].closed, 4403);
    assert.deepEqual(types(sockets[0].received), []);
    assert.equal(await server.running("ws-refused"), 0);
  });

  test("a client that is refused, and tries again with something else", async () => {
    const params = [{ refuse: true }, { name: "Grace" }];
    const { client, sockets } = server.socketClient({ connectionParams: () => params.shift() });
    assert.deepEqual(await query(client, WHO, TURNS_TO_END), { who: "Grace" });
    assert.equal(sockets.length, 2);
    assert.equal(sockets[0].closed, 4403);
  });

  test("the pings of the client are answered", async () => {
    const { client, sockets } = server.socketClient({ keepAlive: 1 });
    const results = ticks(client, "ws-ping", 1);
    const pongs = () => types(sockets[0]?.received ?? []).filter((type) => type === "pong").length;
    await server.until("pong", async () => (pongs() >= 3 ? true : undefined));
    await results.quiet();
    await server.open("ws-ping-1");
    assert.deepEqual(await results.events(), [event(1)]);
    assert.equal(sockets.length, 1);
  });

  test("a client that answers the pings of the server stays", async () => {
    const { client, sockets } = server.socketClient({ path: "/ws-keepalive" });
    const results = ticks(client, "ws-pong", 1);
    const pings = () => types(sockets[0]?.received ?? []).filter((type) => type === "ping").length;
    await server.until("ping", async () => (pings() >= 3 ? true : undefined));
    await results.quiet();
    await server.open("ws-pong-1");
    assert.deepEqual(await results.events(), [event(1)]);
    assert.ok(types(sockets[0].sent).includes("pong"));
    assert.equal(sockets.length, 1);
  });

  test("a client that does not answer is gone", async () => {
    const options = { path: "/ws-keepalive", disablePong: true, retryAttempts: 0 };
    const { client, sockets } = server.socketClient(options);
    const results = ticks(client, "ws-mute", 1);
    assert.match(await failure(results), /Socket closed with event 3008/);
    assert.equal(sockets[0].closed, 3008);
    await server.untilRunning("ws-mute", 0);
  });

  test("100 subscriptions, a query and a mutation on one socket", async () => {
    const { client, sockets } = server.socketClient();
    const all = ids(100).map((n) => ticks(client, `ws-many-${n}`, 2));
    for (const n of ids(100)) await server.untilRunning(`ws-many-${n}`, 1);
    assert.deepEqual(await query(client, NODE), { node: { id: "1", name: "node 1" } });
    const mutation = gql`mutation { change(id: 7) { id name } }`;
    const { data } = await server.settled(client.mutate({ mutation }));
    assert.deepEqual(plain(data), { change: { id: "7", name: "node 7" } });
    for (const id of ids(2)) {
      for (const n of ids(100).reverse()) await server.open(`ws-many-${n}-${id}`);
    }
    for (const results of all) assert.deepEqual(await results.events(), [event(1), event(2)]);
    assert.equal(sockets.length, 1);
    for (const n of ids(100)) await server.untilRunning(`ws-many-${n}`, 0);
  });

  test("the same subscription 1,000 times, on five sockets", async () => {
    // As many operations as a connection has at most.
    const clients = ids(5).map(() => server.socketClient());
    const all = clients.flatMap(({ client }) => ids(200).map(() => ticks(client, "ws-same", 2)));
    await server.untilRunning("ws-same", 1_000);
    await server.open("ws-same-1");
    for (const results of all) assert.equal((await results.next()).data.ticks.id, "1");
    await server.open("ws-same-2");
    for (const results of all) assert.deepEqual(await results.events(), [event(2)]);
    await server.untilRunning("ws-same", 0);
    for (const { sockets } of clients) assert.equal(sockets.length, 1);
  });

  test("a client that ends one subscription of two", async () => {
    const { client, sockets } = server.socketClient();
    const [left, other] = [ticks(client, "ws-left", 2), ticks(client, "ws-other", 1)];
    await server.open("ws-left-1");
    assert.equal((await left.next()).data.ticks.id, "1");
    await server.untilRunning("ws-other", 1);
    left.stop();
    await server.untilRunning("ws-left", 0);
    assert.equal(sockets[0].sent.at(-1).type, "complete");
    await server.open("ws-other-1");
    assert.deepEqual(await other.events(), [event(1)]);
    assert.equal(sockets.length, 1);
  });

  test("an error in an event, and more events after it", async () => {
    const { client } = server.socketClient();
    const odd = gql`subscription { ticks(gate: "ws-odd", to: 3) { odd(gate: "ws-odd") } }`;
    await server.open("ws-odd-1", "ws-odd-2", "ws-odd-3");
    const events = await server.subscribe(client, odd).events();
    assert.deepEqual(
      events.map(({ data, error }) => data?.ticks.odd ?? error.errors[0].message),
      ["odd 1", "this is even", "odd 3"],
    );
    assert.deepEqual(events[1].error.errors[0].path, ["ticks", "odd"]);
  });

  test("operations that are refused, and one that goes on beside them", async () => {
    const { client, sockets } = server.socketClient();
    const results = ticks(client, "ws-beside", 1);
    await server.untilRunning("ws-beside", 1);
    const invalid = server.subscribe(client, gql`subscription { nothing }`);
    assert.deepEqual(await refusal(invalid), ["GRAPHQL_VALIDATION_FAILED"]);
    const refused = server.subscribe(client, gql`subscription { refused }`);
    assert.deepEqual(await refusal(refused), ["there are no events"]);
    await server.open("ws-beside-1");
    assert.deepEqual(await results.events(), [event(1)]);
    assert.equal(sockets.length, 1);
  });

  test("a message that is too long ends the socket", async () => {
    const { client, sockets } = server.socketClient({ path: "/ws-strict" });
    const results = ticks(client, "ws-long", 1);
    await server.untilRunning("ws-long", 1);
    const long = server.subscribe(client, TICKS, { variables: { gate: "x".repeat(1_000), to: 1 } });
    for (const each of [results, long]) {
      assert.match(await failure(each), /Socket closed with event 1009/);
    }
    assert.equal(sockets[0].closed, 1009);
    assert.equal(sockets.length, 1);
    await server.untilRunning("ws-long", 0);
  });

  test("one operation more than are allowed", async () => {
    const { client, sockets } = server.socketClient({ path: "/ws-strict" });
    const all = ids(3).map((n) => ticks(client, `ws-few-${n}`, 1));
    for (const n of ids(3)) await server.untilRunning(`ws-few-${n}`, 1);
    assert.deepEqual(await refusal(ticks(client, "ws-few-4", 1)), ["TOO_MANY_OPERATIONS"]);
    await server.open("ws-few-1-1");
    assert.deepEqual(await all[0].events(), [event(1)]);
    // There is room for one again.
    await server.open("ws-few-4-1");
    assert.deepEqual(await ticks(client, "ws-few-4", 1).events(), [event(1)]);
    await server.open("ws-few-2-1", "ws-few-3-1");
    for (const results of all.slice(1)) assert.deepEqual(await results.events(), [event(1)]);
    assert.equal(sockets.length, 1);
  });

  test("an event of 4 MB", async () => {
    const { client } = server.socketClient();
    const large = gql`subscription ($times: Int!) {
      ticks(gate: "ws-large", to: 1) { say(text: "x", times: $times) }
    }`;
    await server.open("ws-large-1");
    const times = 4 * 1024 * 1024;
    const events = await server.subscribe(client, large, { variables: { times } }).events();
    assert.equal(events.length, 1);
    assert.ok(events[0].data.ticks.say === "x".repeat(times));
  });

  test("a network that fails, and the client that comes back", async () => {
    const proxy = await Proxy.start(server.url());
    try {
      const { client, sockets } = server.socketClient({
        url: `${proxy.url}/ws`,
        // Without this the client tries again only after a close frame.
        shouldRetry: () => true,
      });
      const results = ticks(client, "ws-cut", 2);
      await server.open("ws-cut-1");
      assert.equal((await results.next()).data.ticks.id, "1");
      await server.untilRunning("ws-cut-2", 1);
      proxy.cut();
      // The client subscribes again by itself, and gets the events from the start.
      await server.until("socket", async () => sockets[1]);
      assert.equal((await results.next()).data.ticks.id, "1");
      await server.untilRunning("ws-cut", 1);
      await server.open("ws-cut-2");
      assert.deepEqual(await results.events(), [event(2)]);
      assert.equal(sockets.length, 2);
      await server.untilRunning("ws-cut", 0);
    } finally {
      proxy.close();
    }
  });

  test("a server that stops", async () => {
    // This one keeps its socket after its last operation.
    const waits = server.socketClient({
      path: "/ws-stops",
      lazy: false,
      onNonLazyError: () => {},
      retryAttempts: 0,
    });
    const paths = ["/ws-ends", "/ws"];
    const moves = server.socketClient({ url: () => server.url() + paths.shift() });
    const [running, moving] = [
      ticks(waits.client, "ws-stop", 1),
      ticks(moves.client, "ws-move", 1),
    ];
    await server.untilRunning("ws-stop", 1);
    await server.untilRunning("ws-move", 1);
    await server.stopSockets();

    // What runs may end, and nothing new begins.
    assert.deepEqual(await refusal(ticks(waits.client, "ws-new", 1)), ["SERVER_SHUTTING_DOWN"]);
    await server.open("ws-stop-1");
    assert.deepEqual(await running.events(), [event(1)]);
    assert.equal(await closed(waits.sockets[0]), 1001);
    const late = server.socketClient({ path: "/ws-stops", retryAttempts: 0 });
    assert.match(await failure(ticks(late.client, "ws-late", 1)), /Socket closed/);
    assert.equal(await server.running("ws-late"), 0);

    // Where the time is over, the client goes on with another server.
    assert.equal(await closed(moves.sockets[0]), 1001);
    await server.until("socket", async () => moves.sockets[1]);
    await server.open("ws-move-1");
    assert.deepEqual(await moving.events(), [event(1)]);
    assert.equal(moves.sockets.length, 2);
    await server.untilRunning("ws-move", 0);
  });
}

export function webSocketsWhole(server) {
  test("@defer and @stream over a WebSocket give one response", async () => {
    const { client, sockets } = server.socketClient();
    await server.open("ws-defer-1");
    const deferred = gql`{
      node(id: 1) { id ... @defer { slow(gate: "ws-defer") } }
      nodes(count: 2) @stream { id }
    }`;
    const { data } = await server.settled(client.query({ query: deferred }));
    assert.deepEqual(plain(data), {
      node: { id: "1", slow: "slow 1" },
      nodes: [{ id: "1" }, { id: "2" }],
    });
    assert.deepEqual(types(sockets[0].received), ["connection_ack", "next", "complete"]);
    assert.deepEqual(Object.keys(sockets[0].received[1].payload), ["data"]);
  });
}
