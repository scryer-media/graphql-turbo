// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{collections::HashMap, fmt, fmt::Write};

use crate::by_name::sort_by_name;

/// Indicates whether the user agent should send or receive user credentials
/// (cookies, basic http auth, etc.) from the other domain in the case of
/// cross-origin requests.
#[derive(Debug, Default)]
pub enum Credentials {
    /// Send user credentials if the URL is on the same origin as the calling
    /// script. This is the default value.
    #[default]
    SameOrigin,
    /// Always send user credentials, even for cross-origin calls.
    Include,
    /// Never send or receive user credentials.
    Omit,
}

impl fmt::Display for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SameOrigin => write!(f, "same-origin"),
            Self::Include => write!(f, "include"),
            Self::Omit => write!(f, "omit"),
        }
    }
}

struct GraphiQLVersion<'a>(&'a str);

impl Default for GraphiQLVersion<'_> {
    fn default() -> Self {
        Self("5.2.2")
    }
}

/// Where the page has its scripts and styles from.
const ASSETS: &str = "https://esm.sh";

/// The page. A name in double braces stands for a value.
const PAGE: &str = include_str!("graphiql.html");

/// Text between or inside the quotes of HTML.
struct Html<'a>(&'a str);

impl fmt::Display for Html<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.0.chars() {
            match c {
                '&' | '<' | '>' | '"' | '\'' => write!(f, "&#{};", u32::from(c))?,
                _ => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

/// Text inside the quotes of a string in a script, or in JSON in a script.
///
/// The browser does not read character references there, and looks for the end
/// of the script before it looks at the string.
struct Script<'a>(&'a str);

impl fmt::Display for Script<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.0.chars() {
            match c {
                '\0'..='\x1f' | '\\' | '"' | '\'' | '&' | '<' | '>' | '\u{2028}' | '\u{2029}' => {
                    write!(f, "\\u{:04x}", u32::from(c))?
                }
                _ => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

/// A builder for constructing a GraphiQL (v2) HTML page.
///
/// # Example
///
/// ```rust
/// use graphql_turbo::http::*;
///
/// GraphiQLSource::build()
///     .endpoint("/")
///     .subscription_endpoint("/ws")
///     .header("Authorization", "Bearer [token]")
///     .ws_connection_param("token", "[token]")
///     .credentials(Credentials::Include)
///     .finish();
/// ```
#[derive(Default)]
pub struct GraphiQLSource<'a> {
    endpoint: &'a str,
    subscription_endpoint: Option<&'a str>,
    version: GraphiQLVersion<'a>,
    headers: Option<HashMap<&'a str, &'a str>>,
    ws_connection_params: Option<HashMap<&'a str, &'a str>>,
    title: Option<&'a str>,
    credentials: Credentials,
    assets_url: Option<&'a str>,
    nonce: Option<&'a str>,
}

impl<'a> GraphiQLSource<'a> {
    /// Creates a builder for constructing a GraphiQL (v2) HTML page.
    pub fn build() -> GraphiQLSource<'a> {
        Default::default()
    }

    /// Sets the endpoint of the server GraphiQL will connect to.
    #[must_use]
    pub fn endpoint(self, endpoint: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource { endpoint, ..self }
    }

    /// Sets the subscription endpoint of the server GraphiQL will connect to.
    pub fn subscription_endpoint(self, endpoint: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource {
            subscription_endpoint: Some(endpoint),
            ..self
        }
    }

    /// Sets a header to be sent with requests GraphiQL will send.
    pub fn header(self, name: &'a str, value: &'a str) -> GraphiQLSource<'a> {
        let mut headers = self.headers.unwrap_or_default();
        headers.insert(name, value);
        GraphiQLSource {
            headers: Some(headers),
            ..self
        }
    }

    /// Sets the version of GraphiQL to be fetched.
    pub fn version(self, value: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource {
            version: GraphiQLVersion(value),
            ..self
        }
    }

    /// Sets a WS connection param to be sent during GraphiQL WS connections.
    pub fn ws_connection_param(self, name: &'a str, value: &'a str) -> GraphiQLSource<'a> {
        let mut ws_connection_params = self.ws_connection_params.unwrap_or_default();
        ws_connection_params.insert(name, value);
        GraphiQLSource {
            ws_connection_params: Some(ws_connection_params),
            ..self
        }
    }

    /// Sets the html document title.
    pub fn title(self, title: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource {
            title: Some(title),
            ..self
        }
    }

    /// Sets credentials option for the fetch requests.
    pub fn credentials(self, credentials: Credentials) -> GraphiQLSource<'a> {
        GraphiQLSource {
            credentials,
            ..self
        }
    }

    /// Sets where the page has its scripts, styles and workers from, in place of
    /// `https://esm.sh`: a server that answers the same paths, such as
    /// `/graphiql@5.2.2/dist/style.css`. It is a whole URL, or a path that begins with `/`.
    #[must_use]
    pub fn assets_url(self, url: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource {
            assets_url: Some(url),
            ..self
        }
    }

    /// Sets the nonce of the scripts and styles of the page, for a `Content-Security-Policy`
    /// that has `'nonce-…'` with the same value. Make a new one that nobody can guess for each
    /// response, so do not keep the page then.
    #[must_use]
    pub fn nonce(self, nonce: &'a str) -> GraphiQLSource<'a> {
        GraphiQLSource {
            nonce: Some(nonce),
            ..self
        }
    }

    fn assets(&self) -> &'a str {
        self.assets_url.unwrap_or(ASSETS).trim_end_matches('/')
    }

    /// Returns a GraphiQL (v2) HTML page.
    pub fn finish(self) -> String {
        let mut page = String::with_capacity(PAGE.len() + 512);
        let mut parts = PAGE.split("{{");
        page.push_str(parts.next().unwrap_or_default());
        for part in parts {
            let (name, text) = part.split_once("}}").unwrap_or((part, ""));
            // Writing to a `String` does not fail.
            let _ = self.write_value(&mut page, name);
            page.push_str(text);
        }
        page
    }

    /// Writes what a name in [`PAGE`] stands for.
    fn write_value(&self, page: &mut String, name: &str) -> fmt::Result {
        match name {
            "title" => write!(page, "{}", Html(self.title.unwrap_or("GraphiQL"))),
            "html_version" => write!(page, "{}", Html(self.version.0)),
            "version" => write!(page, "{}", Script(self.version.0)),
            "html_assets" => write!(page, "{}", Html(self.assets())),
            "assets" => write!(page, "{}", Script(self.assets())),
            "nonce" => match self.nonce {
                Some(nonce) => write!(page, " nonce=\"{}\"", Html(nonce)),
                None => Ok(()),
            },
            "credentials" => write!(page, "{}", self.credentials),
            "endpoint" => write!(page, "{}", Script(self.endpoint)),
            "options" => self.write_options(page),
            _ => {
                debug_assert!(false, "the page has no value for {name}");
                Ok(())
            }
        }
    }

    /// Writes the options of the fetcher that are not always there.
    fn write_options(&self, page: &mut String) -> fmt::Result {
        if let Some(endpoint) = self.subscription_endpoint {
            let endpoint = Script(endpoint);
            writeln!(page, "        subscriptionUrl: createUrl('{endpoint}'),")?;
        }
        for (name, values) in [
            ("headers", &self.headers),
            ("wsConnectionParams", &self.ws_connection_params),
        ] {
            let Some(values) = values else { continue };
            // In the same order every time.
            let mut values: Vec<_> = values.iter().collect();
            sort_by_name(&mut values, |(name, _)| name);
            writeln!(page, "        {name}: {{")?;
            for (key, value) in values {
                writeln!(page, "          '{}': '{}',", Script(key), Script(value))?;
            }
            writeln!(page, "        }},")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use expect_test::expect;

    use super::*;

    #[test]
    fn test_with_only_url() {
        let graphiql_source = GraphiQLSource::build().endpoint("/").finish();
        let mut expected = expect![[r#"
<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta name="robots" content="noindex">
    <meta name="referrer" content="origin">

    <title>GraphiQL</title>
    <style>
      body {
        margin: 0;
      }

      #graphiql {
        height: 100dvh;
      }

      .loading {
        height: 100%;
        display: flex;
        align-items: center;
        justify-content: center;
        font-size: 4rem;
      }
    </style>

    <link rel="stylesheet" href="https://esm.sh/graphiql@5.2.2/dist/style.css" />
    <link
      rel="stylesheet"
      href="https://esm.sh/@graphiql/plugin-explorer@5.1.3/dist/style.css"
    />

    <script type="importmap">
      {
        "imports": {
          "react": "https://esm.sh/react@19.1.0",
          "react/": "https://esm.sh/react@19.1.0/",

          "react-dom": "https://esm.sh/react-dom@19.1.0?deps=scheduler@0.26.0",
          "react-dom/client": "https://esm.sh/react-dom@19.1.0/client?deps=scheduler@0.26.0",

          "graphiql": "https://esm.sh/graphiql@5.2.2?standalone&external=react,react-dom,@graphiql/react,graphql",
          "@graphiql/plugin-explorer": "https://esm.sh/@graphiql/plugin-explorer@5.1.3?standalone&external=react,@graphiql/react,graphql",
          "@graphiql/react": "https://esm.sh/@graphiql/react@0.37.3?standalone&external=react,react-dom,graphql,@graphiql/toolkit,@emotion/is-prop-valid",

          "@graphiql/toolkit": "https://esm.sh/@graphiql/toolkit@0.11.3?standalone&external=graphql",
          "graphql": "https://esm.sh/graphql@16.11.0",
          "@emotion/is-prop-valid": "data:text/javascript,"
        }
      }
    </script>

    <script type="module">
      import React from 'react';
      import ReactDOM from 'react-dom/client';
      import { GraphiQL, HISTORY_PLUGIN } from 'graphiql';
      import { createGraphiQLFetcher } from '@graphiql/toolkit';
      import { explorerPlugin } from '@graphiql/plugin-explorer';
      import EditorWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/editor/editor.worker.js?worker&bundle';
      import JsonWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/language/json/json.worker.js?worker&bundle';
      import GraphQLWorker from 'https://esm.sh/monaco-graphql@1.9.0/esm/graphql.worker.js?worker&bundle&deps=monaco-editor@0.52.2,graphql@16.11.0';

      // GraphiQL's setup-workers/esm.sh loads the latest monaco-graphql, even across major versions.
      globalThis.MonacoEnvironment = {
        getWorker(_, label) {
          if (label === 'graphql') return new GraphQLWorker();
          if (label === 'json') return new JsonWorker();
          return new EditorWorker();
        },
      };

      const customFetch = (url, opts = {}) => {
        return fetch(url, {...opts, credentials: 'same-origin'})
      }

      const createUrl = (endpoint, subscription = false) => {
        const url = new URL(endpoint, window.location.origin);
        if (subscription) {
          url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
        }
        return url.toString();
      }

      const fetcher = createGraphiQLFetcher({
        url: createUrl('/'),
        fetch: customFetch,
      });
      const plugins = [HISTORY_PLUGIN, explorerPlugin()];

      function App() {
        return React.createElement(GraphiQL, {
          fetcher,
          plugins,
          defaultEditorToolsVisibility: true,
        });
      }

      const container = document.getElementById('graphiql');
      const root = ReactDOM.createRoot(container);
      root.render(React.createElement(App));
    </script>
  </head>
  <body>
    <div id="graphiql">
      <div class="loading">Loading…</div>
    </div>
  </body>
</html>
"#]];

        expected.indent(false);
        expected.assert_eq(&graphiql_source);
    }

    #[test]
    fn test_with_both_urls() {
        let graphiql_source = GraphiQLSource::build()
            .endpoint("/")
            .subscription_endpoint("/ws")
            .finish();

        let mut expected = expect![[r#"
<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta name="robots" content="noindex">
    <meta name="referrer" content="origin">

    <title>GraphiQL</title>
    <style>
      body {
        margin: 0;
      }

      #graphiql {
        height: 100dvh;
      }

      .loading {
        height: 100%;
        display: flex;
        align-items: center;
        justify-content: center;
        font-size: 4rem;
      }
    </style>

    <link rel="stylesheet" href="https://esm.sh/graphiql@5.2.2/dist/style.css" />
    <link
      rel="stylesheet"
      href="https://esm.sh/@graphiql/plugin-explorer@5.1.3/dist/style.css"
    />

    <script type="importmap">
      {
        "imports": {
          "react": "https://esm.sh/react@19.1.0",
          "react/": "https://esm.sh/react@19.1.0/",

          "react-dom": "https://esm.sh/react-dom@19.1.0?deps=scheduler@0.26.0",
          "react-dom/client": "https://esm.sh/react-dom@19.1.0/client?deps=scheduler@0.26.0",

          "graphiql": "https://esm.sh/graphiql@5.2.2?standalone&external=react,react-dom,@graphiql/react,graphql",
          "@graphiql/plugin-explorer": "https://esm.sh/@graphiql/plugin-explorer@5.1.3?standalone&external=react,@graphiql/react,graphql",
          "@graphiql/react": "https://esm.sh/@graphiql/react@0.37.3?standalone&external=react,react-dom,graphql,@graphiql/toolkit,@emotion/is-prop-valid",

          "@graphiql/toolkit": "https://esm.sh/@graphiql/toolkit@0.11.3?standalone&external=graphql",
          "graphql": "https://esm.sh/graphql@16.11.0",
          "@emotion/is-prop-valid": "data:text/javascript,"
        }
      }
    </script>

    <script type="module">
      import React from 'react';
      import ReactDOM from 'react-dom/client';
      import { GraphiQL, HISTORY_PLUGIN } from 'graphiql';
      import { createGraphiQLFetcher } from '@graphiql/toolkit';
      import { explorerPlugin } from '@graphiql/plugin-explorer';
      import EditorWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/editor/editor.worker.js?worker&bundle';
      import JsonWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/language/json/json.worker.js?worker&bundle';
      import GraphQLWorker from 'https://esm.sh/monaco-graphql@1.9.0/esm/graphql.worker.js?worker&bundle&deps=monaco-editor@0.52.2,graphql@16.11.0';

      // GraphiQL's setup-workers/esm.sh loads the latest monaco-graphql, even across major versions.
      globalThis.MonacoEnvironment = {
        getWorker(_, label) {
          if (label === 'graphql') return new GraphQLWorker();
          if (label === 'json') return new JsonWorker();
          return new EditorWorker();
        },
      };

      const customFetch = (url, opts = {}) => {
        return fetch(url, {...opts, credentials: 'same-origin'})
      }

      const createUrl = (endpoint, subscription = false) => {
        const url = new URL(endpoint, window.location.origin);
        if (subscription) {
          url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
        }
        return url.toString();
      }

      const fetcher = createGraphiQLFetcher({
        url: createUrl('/'),
        fetch: customFetch,
        subscriptionUrl: createUrl('/ws'),
      });
      const plugins = [HISTORY_PLUGIN, explorerPlugin()];

      function App() {
        return React.createElement(GraphiQL, {
          fetcher,
          plugins,
          defaultEditorToolsVisibility: true,
        });
      }

      const container = document.getElementById('graphiql');
      const root = ReactDOM.createRoot(container);
      root.render(React.createElement(App));
    </script>
  </head>
  <body>
    <div id="graphiql">
      <div class="loading">Loading…</div>
    </div>
  </body>
</html>
"#]];

        expected.indent(false);
        expected.assert_eq(&graphiql_source);
    }

    #[test]
    fn test_with_all_options() {
        let graphiql_source = GraphiQLSource::build()
            .endpoint("/")
            .subscription_endpoint("/ws")
            .header("Authorization", "Bearer [token]")
            .version("3.9.0")
            .ws_connection_param("token", "[token]")
            .title("Awesome GraphiQL IDE Test")
            .credentials(Credentials::Include)
            .finish();

        let mut expected = expect![[r#"
<!DOCTYPE html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <meta name="robots" content="noindex">
    <meta name="referrer" content="origin">

    <title>Awesome GraphiQL IDE Test</title>
    <style>
      body {
        margin: 0;
      }

      #graphiql {
        height: 100dvh;
      }

      .loading {
        height: 100%;
        display: flex;
        align-items: center;
        justify-content: center;
        font-size: 4rem;
      }
    </style>

    <link rel="stylesheet" href="https://esm.sh/graphiql@3.9.0/dist/style.css" />
    <link
      rel="stylesheet"
      href="https://esm.sh/@graphiql/plugin-explorer@5.1.3/dist/style.css"
    />

    <script type="importmap">
      {
        "imports": {
          "react": "https://esm.sh/react@19.1.0",
          "react/": "https://esm.sh/react@19.1.0/",

          "react-dom": "https://esm.sh/react-dom@19.1.0?deps=scheduler@0.26.0",
          "react-dom/client": "https://esm.sh/react-dom@19.1.0/client?deps=scheduler@0.26.0",

          "graphiql": "https://esm.sh/graphiql@3.9.0?standalone&external=react,react-dom,@graphiql/react,graphql",
          "@graphiql/plugin-explorer": "https://esm.sh/@graphiql/plugin-explorer@5.1.3?standalone&external=react,@graphiql/react,graphql",
          "@graphiql/react": "https://esm.sh/@graphiql/react@0.37.3?standalone&external=react,react-dom,graphql,@graphiql/toolkit,@emotion/is-prop-valid",

          "@graphiql/toolkit": "https://esm.sh/@graphiql/toolkit@0.11.3?standalone&external=graphql",
          "graphql": "https://esm.sh/graphql@16.11.0",
          "@emotion/is-prop-valid": "data:text/javascript,"
        }
      }
    </script>

    <script type="module">
      import React from 'react';
      import ReactDOM from 'react-dom/client';
      import { GraphiQL, HISTORY_PLUGIN } from 'graphiql';
      import { createGraphiQLFetcher } from '@graphiql/toolkit';
      import { explorerPlugin } from '@graphiql/plugin-explorer';
      import EditorWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/editor/editor.worker.js?worker&bundle';
      import JsonWorker from 'https://esm.sh/monaco-editor@0.52.2/esm/vs/language/json/json.worker.js?worker&bundle';
      import GraphQLWorker from 'https://esm.sh/monaco-graphql@1.9.0/esm/graphql.worker.js?worker&bundle&deps=monaco-editor@0.52.2,graphql@16.11.0';

      // GraphiQL's setup-workers/esm.sh loads the latest monaco-graphql, even across major versions.
      globalThis.MonacoEnvironment = {
        getWorker(_, label) {
          if (label === 'graphql') return new GraphQLWorker();
          if (label === 'json') return new JsonWorker();
          return new EditorWorker();
        },
      };

      const customFetch = (url, opts = {}) => {
        return fetch(url, {...opts, credentials: 'include'})
      }

      const createUrl = (endpoint, subscription = false) => {
        const url = new URL(endpoint, window.location.origin);
        if (subscription) {
          url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:';
        }
        return url.toString();
      }

      const fetcher = createGraphiQLFetcher({
        url: createUrl('/'),
        fetch: customFetch,
        subscriptionUrl: createUrl('/ws'),
        headers: {
          'Authorization': 'Bearer [token]',
        },
        wsConnectionParams: {
          'token': '[token]',
        },
      });
      const plugins = [HISTORY_PLUGIN, explorerPlugin()];

      function App() {
        return React.createElement(GraphiQL, {
          fetcher,
          plugins,
          defaultEditorToolsVisibility: true,
        });
      }

      const container = document.getElementById('graphiql');
      const root = ReactDOM.createRoot(container);
      root.render(React.createElement(App));
    </script>
  </head>
  <body>
    <div id="graphiql">
      <div class="loading">Loading…</div>
    </div>
  </body>
</html>
"#]];

        expected.indent(false);
        expected.assert_eq(&graphiql_source);
    }

    #[test]
    fn the_page_can_have_its_assets_from_elsewhere() {
        for (url, base) in [
            ("https://assets.example/esm/", "https://assets.example/esm"),
            ("/assets", "/assets"),
        ] {
            let page = GraphiQLSource::build().assets_url(url).finish();
            assert!(!page.contains("https://esm.sh"), "{page}");
            // Two styles, nine entries of the import map and three workers.
            for (start, count) in [("href=\"", 2), (": \"", 9), ("from '", 3)] {
                let found = page.matches(&format!("{start}{base}/")).count();
                assert_eq!(found, count, "{start}{base}");
            }
        }
    }

    #[test]
    fn each_script_and_style_has_the_nonce() {
        let page = GraphiQLSource::build().nonce("r4nd0m").finish();
        for expected in [
            r#"<style nonce="r4nd0m">"#,
            r#"<link rel="stylesheet" href="https://esm.sh/graphiql@5.2.2/dist/style.css" nonce="r4nd0m" />"#,
            r#"plugin-explorer@5.1.3/dist/style.css" nonce="r4nd0m""#,
            r#"<script type="importmap" nonce="r4nd0m">"#,
            r#"<script type="module" nonce="r4nd0m">"#,
        ] {
            assert_eq!(page.matches(expected).count(), 1, "{expected}");
        }
        let count = |text: &str| page.matches(text).count();
        assert_eq!(count("<script") + count("<style") + count("<link"), 5);
        assert!(!GraphiQLSource::build().finish().contains("nonce"));
    }

    #[test]
    fn test_values_stay_values() {
        let page = GraphiQLSource::build()
            .endpoint("/graphql?a=1&b='</script>\\\n")
            .title("<b>&\"{{endpoint}}")
            .version("1\"</script>")
            .header("it's", "{{title}}\u{2028}")
            .assets_url("https://a.example/'\"</script>")
            .nonce("a\"><script>")
            .finish();
        for expected in [
            "<title>&#60;b&#62;&#38;&#34;{{endpoint}}</title>",
            r"url: createUrl('/graphql?a=1\u0026b=\u0027\u003c/script\u003e\u005c\u000a'),",
            r"'it\u0027s': '{{title}}\u2028',",
            concat!(
                r#""graphiql": "https://a.example/\u0027\u0022\u003c/script\u003e"#,
                r"/graphiql@1\u0022\u003c/script\u003e?standalone",
            ),
            concat!(
                r#"href="https://a.example/&#39;&#34;&#60;/script&#62;"#,
                r#"/graphiql@1&#34;&#60;/script&#62;/dist/style.css""#,
            ),
            r"import JsonWorker from 'https://a.example/\u0027\u0022\u003c/script\u003e/monaco",
            r#"<script type="module" nonce="a&#34;&#62;&#60;script&#62;">"#,
        ] {
            assert!(page.contains(expected), "{expected} is not in {page}");
        }
        assert_eq!(
            page.matches("</script>").count(),
            PAGE.matches("</script>").count()
        );
    }
}
