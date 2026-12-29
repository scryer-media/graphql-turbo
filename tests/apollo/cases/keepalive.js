// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// The parts with `{}` between those of `@defer`, what a server without the feature does, and
// a server that does not see at once that a client is gone.

import assert from "node:assert/strict";
import { test } from "node:test";

import { gql } from "@apollo/client";

import { JSON_TYPE, PARTS } from "../server.js";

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
