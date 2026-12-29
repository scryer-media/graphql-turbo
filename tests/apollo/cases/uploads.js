// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

// Files, as the package `apollo-upload-client` sends them, which is what applications with
// Apollo Client use. Only what it cannot send is made from what it does send.

import assert from "node:assert/strict";
import { test } from "node:test";

import { CombinedGraphQLErrors, HttpLink, ServerParseError, gql } from "@apollo/client";
import { print } from "@apollo/client/utilities";
import UploadHttpLink from "apollo-upload-client/UploadHttpLink.mjs";

import { Proxy } from "../proxy.js";
import { JSON_TYPE, PARTS, plain } from "../server.js";

const FIELDS = "name contentType content";
const UPLOAD = gql`mutation Upload($file: Upload!) { upload(file: $file) { ${FIELDS} } }`;
const UPLOADS = gql`mutation Uploads($files: [Upload!]!) { uploads(files: $files) { ${FIELDS} } }`;
const ATTACH = gql`mutation Attach($attachment: Attachment!) {
  attach(attachment: $attachment) { ${FIELDS} }
}`;
// The server takes an upload from a web page only with a header that forms cannot have.
const HEADERS = { "apollo-require-preflight": "true" };
const JSON_ONLY = "application/graphql-response+json,application/json;q=0.9";
const EVERY_BYTE = Uint8Array.from({ length: 256 }, (_, byte) => byte);

const hex = (bytes) => Buffer.from(bytes).toString("hex");
const file = (content, name, type) => new File([content], name, { type });
const received = (name, contentType, bytes) => ({ name, contentType, content: hex(bytes) });

function uploader(server, options = {}) {
  const link = (options) => new UploadHttpLink(options);
  return server.client({ link, headers: HEADERS, ...options });
}

/** What the server says that it has got. */
async function sent(server, client, mutation, variables) {
  const { data } = await server.settled(client.mutate({ mutation, variables }));
  return Object.values(plain(data))[0];
}

/** The codes of the errors that a mutation ends with. */
async function codes(server, client, mutation, variables) {
  const { error } = await server.settled(
    client.mutate({ mutation, variables, errorPolicy: "all" }),
  );
  assert.ok(CombinedGraphQLErrors.is(error), String(error));
  return error.errors.map(({ extensions }) => extensions.code);
}

export function uploads(server) {
  test("one file", async () => {
    const { client, requests } = uploader(server);
    const got = await sent(server, client, UPLOAD, { file: file("hello", "a.txt", "text/plain") });
    assert.deepEqual(got, received("a.txt", "text/plain", "hello"));
    assert.equal(requests[0].status, 200);
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("a file with every byte, and what looks like the end of a part", async () => {
    const { client } = uploader(server);
    const bytes = Buffer.concat([EVERY_BYTE, Buffer.from("\r\n--\r\n------formdata"), EVERY_BYTE]);
    const got = await sent(server, client, UPLOAD, { file: file(bytes, "b", "image/png") });
    assert.deepEqual(got, received("b", "image/png", bytes));
  });

  test("an empty file, and one without a name or a type", async () => {
    const { client } = uploader(server);
    const files = [file("", "empty", "text/plain"), new Blob(["x"])];
    assert.deepEqual(await sent(server, client, UPLOADS, { files }), [
      received("empty", "text/plain", ""),
      received("blob", "application/octet-stream", "x"),
    ]);
  });

  test("names with signs that a header cannot have as they are", async () => {
    const { client } = uploader(server);
    const names = ['a "b".txt', "c\\d.txt", "Übergröße 文件 🦀.txt", "50%.txt", "a;b=c.txt", "a\nb"];
    const files = names.map((name) => file(name, name, "text/plain"));
    const got = await sent(server, client, UPLOADS, { files });
    assert.deepEqual(
      got.map(({ name }) => name),
      names,
    );
  });

  test("a file of 5 MB", async () => {
    const { client } = uploader(server);
    const bytes = Buffer.alloc(5 * 1024 * 1024, EVERY_BYTE);
    const got = await sent(server, client, UPLOAD, { file: file(bytes, "large", "a/b") });
    assert.ok(got.content === hex(bytes));
  });

  test("files in an input object, and one of them twice", async () => {
    const { client } = uploader(server);
    const [one, two] = [file("one", "1", "a/b"), file("two", "2", "c/d")];
    const attachment = { note: "n", file: one, more: [two, one] };
    const [first, second] = [received("1", "a/b", "one"), received("2", "c/d", "two")];
    const got = await sent(server, client, ATTACH, { attachment });
    assert.deepEqual(got, [first, second, first]);
  });

  test("an operation without files, which the link sends as JSON", async () => {
    const { client, requests } = uploader(server);
    const query = gql`query One { node(id: 1) { id } }`;
    const { data } = await server.settled(client.query({ query }));
    assert.deepEqual(plain(data), { node: { id: "1" } });
    assert.deepEqual(Object.keys(requests[0].body).sort(), ["operationName", "query", "variables"]);
  });

  test("30 uploads at once", async () => {
    const { client } = uploader(server);
    const all = Array.from({ length: 30 }, (_, index) => {
      const bytes = Buffer.alloc(100_000, index);
      return { bytes, got: sent(server, client, UPLOAD, { file: file(bytes, `${index}`, "a/b") }) };
    });
    for (const [index, { bytes, got }] of all.entries()) {
      assert.deepEqual(await got, received(`${index}`, "a/b", bytes));
    }
  });

  test("a client without the header is refused, and hears why", async () => {
    const { client, requests } = uploader(server, { headers: undefined });
    const variables = { file: file("x", "x", "a/b") };
    assert.deepEqual(await codes(server, client, UPLOAD, variables), ["PREFLIGHT_REQUIRED"]);
    assert.equal(requests[0].status, 400);
  });

  test("a file at the limit and one over it", async () => {
    const { client, requests } = uploader(server, { path: "/small-uploads" });
    const of = (length) => ({ file: file("x".repeat(length), "x", "a/b") });
    const got = await sent(server, client, UPLOAD, of(1_000));
    assert.equal(got.content.length, 2_000);
    assert.deepEqual(await codes(server, client, UPLOAD, of(1_001)), ["PAYLOAD_TOO_LARGE"]);
    assert.equal(requests[1].status, 413);
  });

  test("as many files as are allowed and one more", async () => {
    const { client, requests } = uploader(server, { path: "/small-uploads" });
    const of = (count) => ({
      files: Array.from({ length: count }, (_, index) => file("x", `${index}`, "a/b")),
    });
    assert.equal((await sent(server, client, UPLOADS, of(2))).length, 2);
    assert.deepEqual(await codes(server, client, UPLOADS, of(3)), ["UPLOAD_LIMIT_EXCEEDED"]);
    assert.equal(requests[1].status, 413);
  });

  // The rest is what the link does not send: its form with something else in it.
  const changed = (change) => (options) => {
    change(options.body);
    return options;
  };
  const wrong = [
    [
      "a map that leads to no variable",
      (form) => form.set("map", '{"1":["variables.other"]}'),
      "UPLOAD_MALFORMED",
    ],
    ["a map that is no map", (form) => form.set("map", '["variables.file"]'), "UPLOAD_MALFORMED"],
    ["a map that is no JSON", (form) => form.set("map", "{"), "UPLOAD_MALFORMED"],
    [
      "a map without the file that is there",
      (form) => form.append("2", new Blob(["x"])),
      "UPLOAD_UNMAPPED_FILE",
    ],
    ["a file that is missing", (form) => form.delete("1"), "UPLOAD_MISSING_FILE"],
    ["a file twice", (form) => form.append("1", new Blob(["x"])), "UPLOAD_DUPLICATE_PART"],
    ["no map", (form) => form.delete("map"), "UPLOAD_MALFORMED"],
    ["no operations", (form) => form.delete("operations"), "UPLOAD_MALFORMED"],
  ];
  for (const [name, change, code] of wrong) {
    test(`a form with ${name}`, async () => {
      const { client, requests } = uploader(server, { change: changed(change) });
      const variables = { file: file("x", "x", "a/b") };
      assert.deepEqual(await codes(server, client, UPLOAD, variables), [code]);
      assert.equal(requests[0].status, 400);
      assert.equal(await server.busy(), 0);
    });
  }

  test("a client that leaves in the middle of a file", async () => {
    let isHalf = false;
    const { client } = uploader(server, {
      change: async (options) => {
        const form = new Request("http://127.0.0.1", { method: "POST", body: options.body });
        const type = form.headers.get("content-type");
        const bytes = new Uint8Array(await form.arrayBuffer());
        const body = new ReadableStream(
          {
            pull(controller) {
              if (isHalf) return new Promise(() => {});
              isHalf = true;
              controller.enqueue(bytes.subarray(0, bytes.length / 2));
            },
          },
          { highWaterMark: 0 },
        );
        const headers = { ...options.headers, "content-type": type };
        return { ...options, headers, body, duplex: "half" };
      },
    });
    const controller = new AbortController();
    const answer = client.mutate({
      mutation: UPLOAD,
      variables: { file: file("x".repeat(100_000), "x", "a/b") },
      context: { fetchOptions: { signal: controller.signal } },
    });
    answer.catch(() => {});
    await server.until("request", async () => ((await server.busy()) === 1 ? true : undefined));
    controller.abort();
    await server.until("end", async () => ((await server.busy()) === 0 ? true : undefined));
    await assert.rejects(server.settled(answer), { name: "AbortError" });
    const got = await sent(server, uploader(server).client, UPLOAD, { file: file("y", "y", "a/b") });
    assert.equal(got.content, hex("y"));
  });
}

/** What the link sends, byte for byte. */
export function uploadBytes(server) {
  /** Sends files, and gives what the server got of the request. */
  async function wire(mutation, variables) {
    const proxy = await Proxy.start(server.url());
    try {
      const { client } = uploader(server, { url: proxy.url });
      const got = await sent(server, client, mutation, variables);
      return { got, ...proxy.request() };
    } finally {
      proxy.close();
    }
  }

  /** The body of a form with these parts, each as its headers and its content. */
  function form({ headers }, parts) {
    const type = headers.get("content-type");
    const [, boundary] = /^multipart\/form-data; boundary=([-\w]+)$/.exec(type);
    const text = (part) => `--${boundary}\r\nContent-Disposition: form-data; name=${part}\r\n`;
    return `${parts.map(text).join("")}--${boundary}--\r\n`;
  }

  const operations = (client, mutation, variables) =>
    `"operations"\r\n\r\n${JSON.stringify({
      operationName: mutation.definitions[0].name.value,
      variables,
      query: print(client.documentTransform.transformDocument(mutation)),
    })}`;

  test("the request with one file", async () => {
    const request = await wire(UPLOAD, { file: file("hello", "a.txt", "text/plain") });
    const { client } = server.client();
    assert.match(request.line, /^POST \/(static|dynamic)\/graphql HTTP\/1\.1$/);
    assert.equal(request.headers.get("apollo-require-preflight"), "true");
    assert.equal(
      request.body,
      form(request, [
        operations(client, UPLOAD, { file: null }),
        '"map"\r\n\r\n{"1":["variables.file"]}',
        '"1"; filename="a.txt"\r\nContent-Type: text/plain\r\n\r\nhello',
      ]),
    );
    assert.equal(request.headers.get("content-length"), `${request.body.length}`);
    assert.deepEqual(request.got, received("a.txt", "text/plain", "hello"));
  });

  test("the request with a list of files", async () => {
    const files = [file(EVERY_BYTE, 'ä "b"', "image/png"), new Blob(["x"])];
    const request = await wire(UPLOADS, { files });
    const { client } = server.client();
    const name = Buffer.from("ä %22b%22").toString("latin1");
    const bytes = Buffer.from(EVERY_BYTE).toString("latin1");
    assert.equal(
      request.body,
      form(request, [
        operations(client, UPLOADS, { files: [null, null] }),
        '"map"\r\n\r\n{"1":["variables.files.0"],"2":["variables.files.1"]}',
        `"1"; filename="${name}"\r\nContent-Type: image/png\r\n\r\n${bytes}`,
        '"2"; filename="blob"\r\nContent-Type: application/octet-stream\r\n\r\nx',
      ]),
    );
    assert.deepEqual(request.got, [
      received('ä "b"', "image/png", EVERY_BYTE),
      received("blob", "application/octet-stream", "x"),
    ]);
  });

  test("the request with a file in an input object, which is there twice", async () => {
    const one = file("one", "1", "a/b");
    const request = await wire(ATTACH, { attachment: { note: "n", file: one, more: [one] } });
    const { client } = server.client();
    assert.equal(
      request.body,
      form(request, [
        operations(client, ATTACH, { attachment: { note: "n", file: null, more: [null] } }),
        '"map"\r\n\r\n{"1":["variables.attachment.file","variables.attachment.more.0"]}',
        '"1"; filename="1"\r\nContent-Type: a/b\r\n\r\none',
      ]),
    );
    const got = received("1", "a/b", "one");
    assert.deepEqual(request.got, [got, got]);
  });
}

export function uploadsInParts(server) {
  const DEFERRED = gql`mutation ($file: Upload!, $gate: String!) {
    upload(file: $file) { name ... @defer { slow(gate: $gate) } }
  }`;

  // The client has the link ask for parts, and the link reads one response only.
  test("the link for uploads cannot read an answer in parts", async () => {
    const { client, requests } = uploader(server);
    await server.open("upload-link-0");
    const variables = { file: file("hello", "a", "a/b"), gate: "upload-link" };
    const answer = client.mutate({ mutation: DEFERRED, variables });
    await assert.rejects(server.settled(answer), (error) => {
      assert.ok(ServerParseError.is(error));
      assert.match(error.bodyText, new RegExp(`"data":{"slow":"${hex("hello")}"}`));
      return true;
    });
    assert.match(requests[0].accept, /^multipart\/mixed;incrementalSpec=v0\.2,/);
    assert.match(requests[0].type, PARTS);
  });

  test("the link for uploads gets one response if it asks for that", async () => {
    const link = (options) =>
      new UploadHttpLink({
        ...options,
        fetch: (url, given) =>
          options.fetch(url, { ...given, headers: { ...given.headers, accept: JSON_ONLY } }),
      });
    const { client, requests } = uploader(server, { link });
    await server.open("upload-whole-0");
    const variables = { file: file("hello", "a", "a/b"), gate: "upload-whole" };
    const got = await sent(server, client, DEFERRED, variables);
    assert.deepEqual(got, { name: "a", slow: hex("hello") });
    assert.match(requests[0].type, JSON_TYPE);
  });

  test("a file that is read after the first part of the answer", async () => {
    const content = file("hello", "a", "a/b");
    const { client, requests } = server.client({
      headers: HEADERS,
      keepBodies: true,
      link: (options) => new HttpLink(options),
      // The link of Apollo Client asks for parts, and cannot send a file by itself.
      change: (options) => {
        const operations = JSON.parse(options.body);
        operations.variables.file = null;
        const body = new FormData();
        body.append("operations", JSON.stringify(operations));
        body.append("map", '{"1":["variables.file"]}');
        body.append("1", content);
        const headers = { ...options.headers };
        delete headers["content-type"];
        return { ...options, headers, body };
      },
    });
    const variables = { file: content, gate: "upload-parts" };
    const answer = client.mutate({ mutation: DEFERRED, variables });
    await server.untilRunning("upload-parts-0", 1);
    const first = await server.until("first part", async () =>
      requests[0].received?.includes('"hasNext":true') ? requests[0].received : undefined,
    );
    assert.ok(!first.includes(hex("hello")));
    await server.open("upload-parts-0");
    const { data } = await server.settled(answer);
    assert.deepEqual(plain(data), { upload: { name: "a", slow: hex("hello") } });
    assert.match(requests[0].type, PARTS);
  });
}
