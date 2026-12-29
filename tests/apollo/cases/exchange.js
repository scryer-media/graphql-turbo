// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// What applications do with more than one request: persisted queries, batches, tries after a
// failure, policies for errors, and the ways to keep a list or a cache up to date.

import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { test } from "node:test";

import { CombinedGraphQLErrors, InMemoryCache, gql } from "@apollo/client";
import { BatchHttpLink } from "@apollo/client/link/batch-http";
import { PersistedQueryLink } from "@apollo/client/link/persisted-queries";
import { RetryLink } from "@apollo/client/link/retry";
import { relayStylePagination } from "@apollo/client/utilities";

import { Proxy } from "../proxy.js";
import { plain } from "../server.js";

const sha256 = (text) => createHash("sha256").update(text).digest("hex");
const ids = (count) => Array.from({ length: count }, (_, index) => index + 1);
const node = (id) => ({ id: `${id}`, name: `node ${id}` });
const codes = (error) => {
  assert.ok(CombinedGraphQLErrors.is(error), String(error));
  return error.errors.map(({ extensions }) => extensions?.code);
};

export function exchange(server) {
  /** The data and the error of each, whether it is refused or not. */
  const outcomes = (promises) =>
    server.settled(
      Promise.all(
        promises.map((promise) =>
          promise.then(
            ({ data, error }) => ({ data: plain(data), error }),
            (error) => ({ error }),
          ),
        ),
      ),
    );
  /** The next result that is no state in between. */
  const settledResult = async (results) => {
    for (;;) {
      const result = await results.next();
      if (!result.loading) return result;
    }
  };

  test("50 clients that send the hash of one query at once", async () => {
    const query = gql`query Hashed($id: Int!) { node(id: $id) { id name } }`;
    const round = async () => {
      const clients = ids(50).map(() =>
        server.client({ before: [new PersistedQueryLink({ sha256 })] }),
      );
      const answers = clients.map(({ client }, index) =>
        client.query({ query, variables: { id: index + 1 } }),
      );
      assert.deepEqual(
        await outcomes(answers),
        ids(50).map((id) => ({ data: { node: node(id) }, error: undefined })),
      );
      return clients.map(({ requests }) => requests.map(({ body }) => "query" in body));
    };
    // Each client that found nothing has sent the text, and got its answer for that.
    const first = await round();
    assert.ok(first.some((texts) => texts.length === 2));
    for (const texts of first) assert.deepEqual(texts, [false, true].slice(0, texts.length));
    // Now the server knows it.
    for (const texts of await round()) assert.deepEqual(texts, [false]);
  });

  test("a batch of a query, a mutation, a refused query and one that fails", async () => {
    const { client, requests } = server.client({
      link: (options) => new BatchHttpLink({ ...options, batchMax: 4 }),
    });
    const answers = await outcomes([
      client.query({ query: gql`{ node(id: 1) { id name } }` }),
      client.mutate({ mutation: gql`mutation { change(id: 2) { id name } }` }),
      client.query({ query: gql`{ nothing }` }),
      client.query({ query: gql`{ node(id: 3) { required } }` }),
    ]);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].body.length, 4);
    assert.equal(requests[0].status, 200);
    assert.deepEqual(answers.slice(0, 2), [
      { data: { node: node(1) }, error: undefined },
      { data: { change: node(2) }, error: undefined },
    ]);
    assert.deepEqual(codes(answers[2].error), ["GRAPHQL_VALIDATION_FAILED"]);
    const [error, ...more] = answers[3].error.errors;
    assert.deepEqual(more, []);
    assert.equal(error.message, "this cannot be null");
    assert.deepEqual(error.path, ["node", "required"]);
  });

  test("a batch as long as it may be, and one that is longer", async () => {
    const ask = async (count) => {
      const { client, requests } = server.client({
        path: "/batches-of-3",
        keepBodies: true,
        link: (options) => new BatchHttpLink({ ...options, batchMax: 10 }),
      });
      const queries = ids(count).map((id) => gql`{ node(id: ${id}) { id name } }`);
      const answers = await outcomes(queries.map((query) => client.query({ query })));
      assert.equal(requests.length, 1);
      return [answers, requests[0]];
    };
    const [answers, { status }] = await ask(3);
    assert.equal(status, 200);
    assert.deepEqual(
      answers,
      ids(3).map((id) => ({ data: { node: node(id) }, error: undefined })),
    );
    const [refusals, refused] = await ask(4);
    assert.equal(refused.status, 422);
    const { errors } = JSON.parse(await refused.answer);
    assert.deepEqual(
      errors.map(({ extensions }) => extensions.code),
      ["BATCH_TOO_LARGE"],
    );
    // The link wants a list and says so. What the server said is not in its error.
    for (const { error } of refusals) assert.match(error.message, /with length 1, expected .* 4/);
  });

  test("a client that tries again until the server is there", async () => {
    const proxy = await Proxy.start(server.url(), { refused: 2 });
    try {
      const { client, requests } = server.client({
        url: proxy.url,
        before: [new RetryLink({ delay: { initial: 0, jitter: false }, attempts: { max: 5 } })],
      });
      const [answer] = await outcomes([client.query({ query: gql`{ node(id: 1) { id name } }` })]);
      assert.deepEqual(answer, { data: { node: node(1) }, error: undefined });
      assert.deepEqual(
        requests.map(({ status }) => status),
        [undefined, undefined, 200],
      );
    } finally {
      proxy.close();
    }
  });

  test("what each policy for errors gives", async () => {
    const query = gql`{ node(id: 1) { id fails } }`;
    const data = { node: { id: "1", fails: null } };
    const ask = async (errorPolicy) => {
      const { client, requests } = server.client();
      const [answer] = await outcomes([client.query({ query, errorPolicy })]);
      assert.equal(requests[0].status, 200);
      return answer;
    };
    const isError = (error) => {
      assert.ok(CombinedGraphQLErrors.is(error));
      const errors = error.errors.map(({ message, path }) => ({ message, path }));
      assert.deepEqual(errors, [{ message: "this can be null", path: ["node", "fails"] }]);
    };
    const none = await ask("none");
    assert.equal(none.data, undefined);
    isError(none.error);
    assert.deepEqual(await ask("ignore"), { data, error: undefined });
    const all = await ask("all");
    assert.deepEqual(all.data, data);
    isError(all.error);
  });

  test("a mutation whose answer the client foresees", async () => {
    const { client } = server.client();
    const results = server.watch(client, gql`{ node(id: 5000) { id name } }`);
    const name = async () => (await settledResult(results)).data.node.name;
    assert.equal(await name(), "node 5000");
    const rename = (name, gate, more = "") =>
      client.mutate({
        mutation: gql`mutation ($name: String!, $gate: String!) {
          rename(id: 5000, name: $name, gate: $gate) { id name ${more} }
        }`,
        variables: { name, gate },
        optimisticResponse: { rename: { __typename: "Node", id: "5000", name: "soon", required: "" } },
      });

    const renamed = rename("later", "foreseen");
    assert.equal(await name(), "soon");
    await results.quiet();
    await server.open("foreseen-5000");
    const { data } = await server.settled(renamed);
    assert.deepEqual(plain(data), { rename: { id: "5000", name: "later" } });
    assert.equal(await name(), "later");

    // The client takes back what did not come true.
    const failed = outcomes([rename("never", "unforeseen", "required")]);
    assert.equal(await name(), "soon");
    await server.open("unforeseen-5000");
    const [{ error }] = await failed;
    assert.equal(error.errors[0].message, "this cannot be null");
    assert.equal(await name(), "later");
  });

  test("a mutation after which the client asks again", async () => {
    const { client } = server.client();
    const query = gql`{ count(name: "again") }`;
    const results = server.watch(client, query);
    assert.equal((await settledResult(results)).data.count, 1);
    const mutation = gql`mutation { change(id: 1) { id } }`;
    const options = { mutation, refetchQueries: [query], awaitRefetchQueries: true };
    await server.settled(client.mutate(options));
    assert.equal((await settledResult(results)).data.count, 2);
  });

  test("the pages of a connection", async () => {
    const typePolicies = { Query: { fields: { page: relayStylePagination() } } };
    const { client, requests } = server.client({ cache: new InMemoryCache({ typePolicies }) });
    const query = gql`query ($after: String) {
      page(first: 3, after: $after) {
        edges { cursor node { id } }
        pageInfo { hasNextPage endCursor }
      }
    }`;
    const observable = client.watchQuery({ query });
    const results = server.results(observable);
    const page = async (last, hasNextPage) => {
      const { edges, pageInfo } = plain((await settledResult(results)).data).page;
      assert.deepEqual(
        edges,
        ids(last).map((id) => ({ cursor: `${id}`, node: { id: `${id}` } })),
      );
      assert.deepEqual(pageInfo, { hasNextPage, endCursor: `${last}` });
      return { variables: { after: pageInfo.endCursor } };
    };
    let more = await page(3, true);
    for (const [last, hasNextPage] of [
      [6, true],
      [7, false],
    ]) {
      await server.settled(observable.fetchMore(more));
      more = await page(last, hasNextPage);
    }
    assert.equal(requests.length, 3);
  });

  test("a query that is asked again and again until it is not", async () => {
    const { client, requests } = server.client();
    const observable = client.watchQuery({ query: gql`{ count(name: "poll") }`, pollInterval: 1 });
    const results = server.results(observable);
    for (const count of ids(4)) assert.equal((await settledResult(results)).data.count, count);
    observable.stopPolling();
    const asked = requests.length;
    for (const _ of ids(50)) await server.running("nothing");
    assert.equal(requests.length, asked);
  });
}
