// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Text in the data that looks like what is around it, or is long.

import assert from "node:assert/strict";
import { test } from "node:test";

import { gql } from "@apollo/client";

import { PARTS } from "../server.js";

const QUERY = gql`
  query ($text: String!, $times: Int!) {
    node(id: 1) { id ... @defer { say(text: $text, times: $times) } }
  }
`;

const TEXTS = {
  "the boundary": ["---", 1],
  "a delimiter": ["\r\n---\r\n", 1],
  "the last delimiter": ["\r\n-----\r\n", 1],
  "two hyphens": ["--", 1],
  "a whole part": ['\r\n---\r\nContent-Type: application/json\r\n\r\n{"hasNext":false}\r\n-----\r\n', 3],
  "what JSON escapes": ['"\\/\b\f\n\r\t\u0000\u001f\u007f', 5],
  "characters of all lengths": ["aé漢😀𝒳\u2028\u2029\ufeff e\u0301👩‍👩‍👧", 100],
  // The pieces of a body end anywhere, also inside a character.
  "four million bytes": ["0123456789é漢😀\r\n---\r\n", 150_000],
};

export function text(server) {
  for (const [what, [text, times]] of Object.entries(TEXTS)) {
    test(`text with ${what}`, async () => {
      const { client, requests } = server.client();
      const results = server.watch(client, QUERY, { variables: { text, times } });
      await results.partial({ node: { id: "1" } });
      assert.match(requests[0].type, PARTS);
      const [last, ...others] = await results.rest();
      assert.deepEqual(others, []);
      assert.equal(last.error, undefined);
      // Not `equal`, which would print both.
      const expected = Buffer.from(text.repeat(times));
      assert.ok(Buffer.from(last.data.node.say).equals(expected));
    });
  }
}
