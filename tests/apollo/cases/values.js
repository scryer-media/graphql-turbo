// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Variables of each kind of input, and what the server makes of them.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, gql } from "@apollo/client";

import { plain } from "../server.js";

const DESCRIBE = gql`query ($everything: Everything!) { describe(everything: $everything) }`;
const FIND = gql`query ($by: NodeBy!) { find(by: $by) { id } }`;
const LEAST = {
  int: -2147483648,
  float: 1.5,
  text: 'a "quote"\nand 日本 \u{1F600}',
  flag: true,
  id: "a-1",
  color: "RED",
  time: "2026-01-02T03:04:05Z",
  list: [],
  lists: [],
};
const DESCRIBED = '-2147483648 1.5 "a \\"quote\\"\\nand 日本 \u{1F600}" true a-1';

export function values(server) {
  const ask = (query, variables) => {
    const { client } = server.client();
    return server.settled(
      client.query({ query, variables }).then(
        ({ data }) => plain(data),
        (error) => error,
      ),
    );
  };
  const describe = async (more) => {
    const answer = await ask(DESCRIBE, { everything: { ...LEAST, ...more } });
    return answer.describe ?? answer;
  };

  test("an input object with what it has to have", async () => {
    assert.equal(await describe(), `${DESCRIBED} RED 2026-01-02T03:04:05Z undefined 7 [] [] none`);
  });

  test("an input object with all that it can have", async () => {
    const more = {
      int: 2147483647,
      float: 3,
      flag: false,
      id: 5,
      color: "DARK_BLUE",
      maybe: 0,
      filled: 8,
      list: [1, 2],
      lists: [[1, null], []],
      inner: { ...LEAST, maybe: null, inner: null },
    };
    const text = DESCRIBED.replace("-2147483648 1.5", "2147483647 3").replace("true a-1", "false 5");
    const inner = `${DESCRIBED} RED 2026-01-02T03:04:05Z null 7 [] [] none`;
    assert.equal(
      await describe(more),
      `${text} DARK_BLUE 2026-01-02T03:04:05Z 0 8 [1, 2] [[Some(1), None], []] (${inner})`,
    );
  });

  test("one value in place of a list", async () => {
    const text = `${DESCRIBED} RED 2026-01-02T03:04:05Z undefined 7 [5] [[Some(6)]] none`;
    assert.equal(await describe({ list: 5, lists: 6 }), text);
  });

  for (const [what, more] of [
    ["a number that is too large", { int: 2147483648 }],
    ["a text for a number", { int: "1" }],
    ["a fraction for a whole number", { int: 1.5 }],
    ["a number for a text", { text: 1 }],
    ["null for what cannot be null", { flag: null }],
    ["nothing for what has to be there", { id: undefined }],
    ["a name that the enum does not have", { color: "BLUE" }],
    ["what the scalar refuses", { time: "noon" }],
    ["null in a list that has none", { list: [1, null] }],
    ["a field that is not there", { other: 1 }],
    ["a mistake inside of an inner object", { inner: { ...LEAST, int: "1" } }],
  ]) {
    test(`${what} is refused`, async () => {
      const error = await describe(more);
      assert.ok(CombinedGraphQLErrors.is(error), String(error));
      const codes = error.errors.map(({ extensions }) => extensions?.code);
      assert.deepEqual(codes, ["BAD_USER_INPUT"]);
    });
  }

  test("an input object with one of its fields", async () => {
    assert.deepEqual(await ask(FIND, { by: { id: 3 } }), { find: { id: "3" } });
    assert.deepEqual(await ask(FIND, { by: { name: "node 4" } }), { find: { id: "4" } });
    for (const by of [{}, { id: 3, name: "node 3" }, { id: null }, { id: 3, name: null }]) {
      const error = await ask(FIND, { by });
      assert.ok(CombinedGraphQLErrors.is(error), JSON.stringify(by));
      const codes = error.errors.map(({ extensions }) => extensions?.code);
      assert.deepEqual(codes, ["BAD_USER_INPUT"], JSON.stringify(by));
    }
  });

  test("scalars of the schema come back as they are", async () => {
    const time = gql`query ($time: Time!) { time(time: $time) }`;
    assert.deepEqual(await ask(time, { time: "2026-12-31T23:59:59Z" }), { time: "2026-12-31T23:59:59Z" });
    const echo = gql`query ($value: JSON!) { echo(value: $value) }`;
    for (const value of [
      { a: [1, -2.5, true, null, "x"], b: { "not a name": {} }, big: Number.MAX_SAFE_INTEGER },
      [],
      "text",
      0,
      false,
    ]) {
      assert.deepEqual(await ask(echo, { value }), { echo: value });
    }
  });

  test("the entities of a federated graph", async () => {
    const query = gql`query ($of: [_Any!]!) {
      _entities(representations: $of) { ... on Node { id name } }
    }`;
    const of = ["3", "4"].map((id) => ({ __typename: "Node", id }));
    const names = [
      { id: "3", name: "node 3" },
      { id: "4", name: "node 4" },
    ];
    assert.deepEqual(await ask(query, { of }), { _entities: names });
    const error = await ask(query, { of: [{ __typename: "Nothing", id: "1" }] });
    assert.ok(CombinedGraphQLErrors.is(error), String(error));
  });
}
