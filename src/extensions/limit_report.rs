// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::sync::{Arc, Mutex, PoisonError};

use crate::{
    LimitKind, LimitMode, Name, Response, Value,
    extensions::{
        BoxFuture, EventSharing, Extension, ExtensionContext, ExtensionFactory, LimitUsage,
        NextExecute,
    },
    hash::IndexMap,
    value,
};

/// Whether a request has a report of its limits, for the data of the request or of its
/// session. It goes before what the schema says with [`LimitReport`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ReportLimits {
    /// It has one.
    On,
    /// It has none.
    Off,
}

/// Limit report extension
///
/// This extension adds the field `limits` to the extensions of a response, and to those of
/// each event of a subscription: which limits the request was held to, how much it used of
/// each, and which of those of the schema would have refused it if it was held to a safe
/// maximum that is larger. A request that is refused before it runs has no report, but an
/// error with the limit.
///
/// With the feature `incremental-delivery`, an operation with `@defer` or `@stream` has its
/// report in the first response, with what that one used. The later ones have none.
///
/// The numbers tell a client how far it can go, so this is for development, or for requests
/// of people who may know them.
///
/// ```
/// use graphql_turbo::{
///     extensions::{LimitReport, ReportLimits},
///     *,
/// };
///
/// struct Query;
///
/// #[Object]
/// impl Query {
///     async fn value(&self) -> i32 {
///         1
///     }
/// }
///
/// # tokio::runtime::Runtime::new().unwrap().block_on(async {
/// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
///     .extension(LimitReport::on_request())
///     .limit_depth(5)
///     .finish()
///     .unwrap();
///
/// let response = schema.execute("{ value }").await;
/// assert!(response.extensions.is_empty());
///
/// let request = Request::new("{ value }").data(ReportLimits::On);
/// let response = schema.execute(request).await;
/// let report = serde_json::to_value(&response.extensions["limits"]).unwrap();
/// assert_eq!(report["mode"], "STRICT");
/// assert_eq!(report["used"]["DEPTH"], serde_json::json!({ "used": 1, "limit": 5 }));
/// # });
/// ```
#[derive(Clone, Copy, Debug)]
pub struct LimitReport {
    by_default: ReportLimits,
}

impl LimitReport {
    /// Reports for each request that has no [`ReportLimits::Off`] in its data.
    #[must_use]
    pub const fn always() -> Self {
        Self {
            by_default: ReportLimits::On,
        }
    }

    /// Reports only for a request that has [`ReportLimits::On`] in its data.
    #[must_use]
    pub const fn on_request() -> Self {
        Self {
            by_default: ReportLimits::Off,
        }
    }
}

impl ExtensionFactory for LimitReport {
    fn create(&self) -> Arc<dyn Extension> {
        Arc::new(LimitReportExtension {
            by_default: self.by_default,
            report: Mutex::default(),
        })
    }

    fn event_sharing(&self) -> EventSharing {
        EventSharing::WithoutResolve
    }
}

struct LimitReportExtension {
    by_default: ReportLimits,
    /// Of the answer that is executed now.
    report: Mutex<Option<Value>>,
}

impl LimitReportExtension {
    fn put(&self, report: Option<Value>) -> Option<Value> {
        let mut last = self.report.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *last, report)
    }
}

impl Extension for LimitReportExtension {
    fn execute<'a>(
        &'a self,
        ctx: &'a ExtensionContext<'_>,
        operation_name: Option<&'a str>,
        next: NextExecute<'a>,
    ) -> BoxFuture<'a, Response> {
        if !self.wants_limits_used(ctx) {
            return next.run(ctx, operation_name).into_boxed();
        }
        Box::pin(async move {
            let response = next.run(ctx, operation_name).await;
            match self.put(None) {
                Some(report) => response.extension("limits", report),
                None => response,
            }
        })
    }

    fn has_resolve(&self) -> bool {
        false
    }

    fn wants_limits_used(&self, ctx: &ExtensionContext<'_>) -> bool {
        match ctx.data_opt().unwrap_or(&self.by_default) {
            ReportLimits::On => true,
            ReportLimits::Off => false,
        }
    }

    fn limits_used(&self, _: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
        self.put(Some(report(usage)));
    }

    #[cfg(feature = "incremental-delivery")]
    fn limits_used_so_far(&self, _: &ExtensionContext<'_>, usage: &LimitUsage<'_>) {
        self.put(Some(report(usage)));
    }
}

/// Numbers and fixed names, and nothing that a request has in it.
fn report(usage: &LimitUsage<'_>) -> Value {
    let mode = match usage.mode() {
        LimitMode::Strict => "STRICT",
        LimitMode::SafeMax => "SAFE_MAX",
    };
    let used: IndexMap<Name, Value> = LimitKind::ALL
        .iter()
        .map(|kind| {
            let numbers = value!({
                "used": (usage.used(*kind)),
                "limit": (usage.limit(*kind)),
            });
            (Name::new(kind.as_str()), numbers)
        })
        .collect();
    let would_refuse = LimitKind::ALL.iter().filter_map(|kind| {
        let (used, configured) = (usage.used(*kind)?, usage.configured(*kind)?);
        let is_past = usage.mode() == LimitMode::SafeMax && used > configured;
        is_past.then(|| {
            value!({
                "limit": (kind.as_str()),
                "code": (kind.error_code().as_str()),
                "configured": configured,
                "used": used,
            })
        })
    });
    value!({
        "mode": mode,
        "shared": (usage.is_shared()),
        "used": (Value::Object(used)),
        "wouldRefuse": (Value::List(would_refuse.collect())),
    })
}
