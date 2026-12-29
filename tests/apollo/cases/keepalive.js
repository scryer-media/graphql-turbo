// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The parts with `{}` between those of `@defer`, what a server without the feature does, and
// a server that does not see at once that a client is gone, and one that stops.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { JSON_TYPE, PARTS, payloads, plain } from "../server.js";

const BEAT = "\r\nContent-Type: application/json; charset=utf-8\r\n\r\n{}\r\n---";

export function incrementalKeepalive(server) {
  test("an idle answer in parts has parts that the client passes over", async () => {
    const { client, requests } = server.client({ path: "/keepalive", keepBodies: true });
    const results = server.watch(
      client,
      gql`{ nodes(count: 2) { id ... @defer { slow(gate: "idle") } } }`,
    );
    await results.partial({ nodes: [{ id: "1" }, { id: "2" }] });
    const beats = (count) =>
      server.until("keep-alive part", async () =>
        requests[0].received.split(BEAT).length > count ? true : undefined,
      );
    await beats(3);
    await results.quiet();
    await server.open("idle-2");
    await results.partial({ nodes: [{ id: "1" }, { id: "2", slow: "slow 2" }] });
    await beats(6);
    await results.quiet();
    await server.open("idle-1");
    await results.whole({
      nodes: [
        { id: "1", slow: "slow 1" },
        { id: "2", slow: "slow 2" },
      ],
    });
    assert.match(requests[0].type, PARTS);
  });
}

export function stopped(server) {
  const codes = ({ error }) => {
    assert.ok(CombinedGraphQLErrors.is(error), `not an error of GraphQL: ${error}`);
    return error.errors.map(({ extensions }) => extensions?.code);
  };
  const SHUTTING_DOWN = "SERVER_SHUTTING_DOWN";

  test("a server that stops ends its answers in parts", async () => {
    const { client, requests } = server.client({ path: "/parts-end", keepBodies: true });
    const ticks = gql`subscription { ticks(gate: "end-sub", to: 1) { id } }`;
    const events = server.subscribe(client, ticks);
    await server.untilRunning("end-sub", 1);
    const results = server.watch(
      client,
      gql`{ node(id: 1) { id ... @defer { name slow(gate: "end-defer") } } }`,
    );
    await results.partial({ node: { id: "1" } });
    await server.untilRunning("end-defer-1", 1);
    await server.stopParts();

    // The client hears that this is not all, and keeps what it has.
    const [last, ...others] = await results.rest();
    assert.deepEqual(others, []);
    assert.deepEqual(plain(last.data), { node: { id: "1" } });
    assert.deepEqual(codes(last), [SHUTTING_DOWN]);
    const sent = await payloads(requests[1]);
    assert.equal(sent.at(-1).hasNext, false);
    assert.match(await requests[1].answer, /\r\n-----\r\n$/);
    const ended = await events.events();
    assert.equal(ended.length, 1);
    assert.match(await requests[0].answer, /SERVER_SHUTTING_DOWN.*\r\n--graphql--\r\n$/s);
    await server.untilRunning("end-defer-1", 0);
    await server.untilRunning("end-sub", 0);

    // A query is answered whole, and no subscription begins.
    const query = gql`{ node(id: 2) { id ... @defer { name } } }`;
    await server.watch(client, query).whole({ node: { id: "2", name: "node 2" } });
    assert.match(requests[2].type, JSON_TYPE);
    const late = gql`subscription { ticks(gate: "end-late", to: 1) { id } }`;
    const refused = server.subscribe(client, late);
    await server.until("refusal", async () => refused.waiting[0]);
    assert.equal(requests[3].status, 503);
    assert.match(await requests[3].answer, /SERVER_SHUTTING_DOWN/);
    assert.equal(await server.running("end-late"), 0);
  });
}

export function withoutParts(server) {
  test("a server without the feature does not know @defer", async () => {
    const { client, requests } = server.client();
    const query = gql`{ node(id: 1) { id ... @defer { name } } }`;
    const result = await server.watch(client, query).next();
    assert.deepEqual(
      result.error.errors.map(({ extensions }) => extensions.code),
      ["GRAPHQL_VALIDATION_FAILED"],
    );
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("a client that asks for parts gets one response", async () => {
    const accept = "multipart/mixed;incrementalSpec=v0.2,application/graphql-response+json";
    const { client, requests } = server.client({ headers: { accept } });
    const results = server.watch(client, gql`{ node(id: 1) { id name } }`);
    await results.whole({ node: { id: "1", name: "node 1" } });
    assert.match(requests[0].accept, /^multipart\/mixed;incrementalSpec=v0\.2/);
    assert.match(requests[0].type, JSON_TYPE);
  });
}

export function withHalfClosed(server) {
  test("the keep-alive ends a subscription whose client left", async () => {
    const { client } = server.client({ path: "/keepalive" });
    const query = gql`subscription { ticks(gate: "half-sub", to: 1) { id } }`;
    const results = server.subscribe(client, query);
    await server.untilRunning("half-sub", 1);
    results.stop();
    await server.untilRunning("half-sub", 0);
  });

  test("the keep-alive ends an answer in parts whose client left", async () => {
    const { client } = server.client({ path: "/keepalive" });
    const query = gql`{ node(id: 1) { id ... @defer { slow(gate: "half-defer") } } }`;
    const results = server.watch(client, query);
    await results.partial({ node: { id: "1" } });
    await server.untilRunning("half-defer-1", 1);
    results.stop();
    await server.untilRunning("half-defer-1", 0);
  });
}
