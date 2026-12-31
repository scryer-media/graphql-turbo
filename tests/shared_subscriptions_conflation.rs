// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! Which of the events of a hub a subscriber is sent. The test runs the tasks and says when a
//! time is over, so nothing in here takes time.

#![cfg(all(feature = "resolvers", feature = "shared-subscriptions"))]

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{FutureExt, StreamExt, stream::BoxStream};
use graphql_turbo::{
    extensions::Analyzer,
    runtime::{FutureObj, Spawn, SpawnError, Timer},
    shared_subscriptions::*,
    *,
};
use tokio::sync::Semaphore;

#[path = "support/clock.rs"]
mod clock;
#[path = "support/tasks.rs"]
#[allow(dead_code)]
mod tasks;

use clock::Clock;
use tasks::{NoTimer, Tasks};

/// So long that nothing of it is over in a test before the clock says so.
const INTERVAL: Duration = Duration::from_secs(1_000_000);

#[derive(Default)]
struct Seen {
    /// The numbers of the events that were resolved, in that order.
    calls: Mutex<Vec<i32>>,
}

/// Its key is the hundreds of its number, which says when it was sent.
struct Price {
    number: i32,
    cents: i32,
    seen: Arc<Seen>,
    gate: Arc<Semaphore>,
}

#[derive(Clone)]
struct Viewer;

#[Object]
impl Price {
    async fn number(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        self.number
    }

    /// There is none if it is negative.
    async fn cents(&self) -> Option<Result<i32>> {
        self.seen.calls.lock().unwrap().push(self.number);
        Some(match self.cents {
            0.. => Ok(self.cents),
            _ => Err("no price".into()),
        })
    }

    async fn later(&self) -> i32 {
        self.seen.calls.lock().unwrap().push(self.number);
        self.gate.acquire().await.unwrap().forget();
        self.number
    }

    /// 60 bytes.
    async fn text(&self) -> String {
        "x".repeat(60)
    }

    /// Who asks for this resolves all alone.
    #[graphql(shared = false)]
    async fn own(&self, ctx: &Context<'_>) -> bool {
        ctx.data_opt::<Viewer>().is_some()
    }
}

struct Query;

#[Object]
impl Query {
    async fn one(&self) -> i32 {
        1
    }
}

struct Subscription {
    prices: SharedEvents<Price>,
    topics: SharedTopics<i32, Price>,
}

#[Subscription]
impl Subscription {
    #[graphql(shared)]
    async fn price(&self) -> SharedStream<Price> {
        self.prices.subscribe()
    }

    #[graphql(shared)]
    async fn topic(&self, id: i32) -> SharedStream<Price> {
        self.topics.subscribe(&id)
    }

    /// The same without the attribute.
    async fn plain(&self) -> SharedStream<Price> {
        self.prices.subscribe()
    }
}

struct Test {
    schema: Schema<Query, EmptyMutation, Subscription>,
    prices: SharedEvents<Price>,
    topics: SharedTopics<i32, Price>,
    seen: Arc<Seen>,
    gate: Arc<Semaphore>,
}

type Responses = BoxStream<'static, Response>;

impl Test {
    fn new(options: SharedOptions<Price>) -> Self {
        Self::with(Tasks, Clock, options)
    }

    fn with(
        spawner: impl Spawn + Clone + Send + Sync + 'static,
        timer: impl Timer + Clone,
        options: SharedOptions<Price>,
    ) -> Self {
        let prices = SharedEvents::new(spawner.clone(), timer.clone(), options.clone());
        let topics = SharedTopics::new(spawner, timer, options);
        let subscription = Subscription {
            prices: prices.clone(),
            topics: topics.clone(),
        };
        let schema = Schema::build(Query, EmptyMutation, subscription)
            .document_cache(DocumentCacheOptions::default())
            .extension(Analyzer);
        Self {
            schema: schema.finish().unwrap(),
            prices,
            topics,
            seen: Arc::default(),
            gate: Arc::new(Semaphore::new(0)),
        }
    }

    fn event(&self, number: i32, cents: i32) -> Price {
        Price {
            number,
            cents,
            seen: self.seen.clone(),
            gate: self.gate.clone(),
        }
    }

    /// To the hub and to the topic 1.
    fn send(&self, number: i32) {
        self.send_cents(number, 1);
    }

    fn send_cents(&self, number: i32, cents: i32) {
        self.prices.send(self.event(number, cents)).unwrap();
        self.topics.send(&1, self.event(number, cents)).unwrap();
    }

    fn send_all(&self, numbers: impl IntoIterator<Item = i32>) {
        numbers.into_iter().for_each(|number| self.send(number));
    }

    fn start(&self, query: &str) -> Subscriber {
        let request = Request::new(query).data(Viewer);
        Subscriber(self.schema.execute_stream(request).boxed())
    }

    /// One that has subscribed, and waits for the first event.
    fn subscribe(&self, query: &str) -> Subscriber {
        let mut subscriber = self.start(query);
        assert_eq!(subscriber.next(), None);
        subscriber
    }

    /// One of a group, one that is alone, and one of each in a topic.
    fn each_kind(&self) -> [Subscriber; 4] {
        KINDS.map(|query| self.subscribe(query))
    }

    fn take_calls(&self) -> Vec<i32> {
        std::mem::take(&mut self.seen.calls.lock().unwrap())
    }

    /// How many events there are, whoever has them.
    fn alive(&self) -> usize {
        Arc::strong_count(&self.seen) - 1
    }
}

const GROUPED: &str = "subscription { price { number } }";
const ALONE: &str = "subscription { price { number own } }";
const KINDS: [&str; 4] = [
    GROUPED,
    ALONE,
    "subscription { topic(id: 1) { number } }",
    "subscription { topic(id: 1) { number own } }",
];

struct Subscriber(Responses);

/// Runs the tasks until something is there.
fn poll(responses: &mut Responses) -> Option<Option<Response>> {
    loop {
        if let Some(polled) = responses.next().now_or_never() {
            return Some(polled);
        }
        if !Tasks::run() {
            return None;
        }
    }
}

impl Subscriber {
    /// The JSON of the next response, without that of `Analyzer`. `None` if there is none yet.
    fn next(&mut self) -> Option<String> {
        let mut response = poll(&mut self.0)?.expect("it goes on");
        response.extensions.remove("analyzer");
        Some(String::from_utf8(response.into_json_text()).unwrap())
    }

    fn json(&mut self) -> serde_json::Value {
        let text = self.next().expect("there is a response");
        serde_json::from_str(&text).unwrap()
    }

    /// The number of the next event, and what it says of others.
    fn told(&mut self) -> (i32, Vec<(String, u64)>) {
        let json = self.json();
        assert_eq!(json.get("errors"), None);
        let field = json["data"].as_object().unwrap().values().next().unwrap();
        if let Some(own) = field.get("own") {
            assert_eq!(*own, true);
        }
        let skipped = json["extensions"]["skippedEvents"].as_array();
        let skipped = skipped.into_iter().flatten().map(|skipped| {
            let cause = skipped["cause"].as_str().unwrap().to_owned();
            (cause, skipped["count"].as_u64().unwrap())
        });
        (field["number"].as_i64().unwrap() as i32, skipped.collect())
    }

    /// All that is there.
    fn numbers(&mut self) -> Vec<i32> {
        let mut numbers = Vec::new();
        while let Some(Some(response)) = poll(&mut self.0) {
            assert_eq!(response.errors, []);
            let data = serde_json::to_string(&response.data).unwrap();
            let data: serde_json::Value = serde_json::from_str(&data).unwrap();
            let field = data.as_object().unwrap().values().next().unwrap();
            numbers.push(field["number"].as_i64().unwrap() as i32);
        }
        numbers
    }

    fn is_over(&mut self) -> bool {
        matches!(poll(&mut self.0), Some(None))
    }
}

fn every() -> SharedOptions<Price> {
    SharedOptions::new(100, Lag::Skip)
}

fn latest() -> SharedOptions<Price> {
    every().delivery(Delivery::Latest)
}

fn by_key(max_keys: usize) -> SharedOptions<Price> {
    let key = |price: &Price| price.number / 100;
    every().delivery(Delivery::latest_by_key(max_keys, key))
}

fn told(number: i32, skipped: &[(&str, u64)]) -> (i32, Vec<(String, u64)>) {
    let skipped = skipped.iter();
    let skipped = skipped.map(|(cause, count)| ((*cause).to_owned(), *count));
    (number, skipped.collect())
}

/// Without an option an answer is what it always was, and nothing waits for a time.
#[test]
fn every_event_is_sent_in_its_order() {
    let test = Test::with(Tasks, NoTimer, every());
    let mut all = test.each_kind();
    test.send_all([1, 2, 1, 3]);
    for (subscriber, text) in all.iter_mut().zip([
        r#"{"data":{"price":{"number":1}}}"#,
        r#"{"data":{"price":{"number":1,"own":true}}}"#,
        r#"{"data":{"topic":{"number":1}}}"#,
        r#"{"data":{"topic":{"number":1,"own":true}}}"#,
    ]) {
        assert_eq!(subscriber.next().unwrap(), text);
        assert_eq!(subscriber.numbers(), [2, 1, 3]);
    }
    let stats = test.prices.stats();
    let skipped = [
        stats.events_lagged,
        stats.events_conflated,
        stats.events_paced,
    ];
    assert_eq!(skipped, [0, 0, 0]);
    drop(all);
    assert_eq!((test.alive(), Tasks::count()), (0, 0));
}

#[test]
fn only_the_newest_event_waits() {
    let test = Test::new(latest().report_skipped());
    let mut all = test.each_kind();
    test.send(1);
    // It keeps up.
    assert!(all.iter_mut().all(|one| one.told() == told(1, &[])));
    test.send_all(2..=5);
    // The one before was taken, and only the newest is kept, once for each hub.
    assert_eq!(test.alive(), 2);
    assert_eq!(all[0].told(), told(5, &[("CONFLATED", 3)]));
    test.send(6);
    assert_eq!(all[0].told(), told(6, &[]));
    for subscriber in &mut all[1..] {
        assert_eq!(subscriber.told(), told(6, &[("CONFLATED", 4)]));
        assert_eq!(subscriber.next(), None);
    }
    let conflated = |stats: SharedStats| (stats.events_lagged, stats.events_conflated);
    assert_eq!(conflated(test.prices.stats()), (0, 7));
    assert_eq!(conflated(test.topics.stats()), (0, 8));
}

/// A slow client is told of nothing if it is not wanted.
#[test]
fn the_notice_is_an_option() {
    let expected = |notice: &str| format!("{{\"data\":{{\"price\":{{\"number\":3}}}}{notice}}}");
    for (options, notice) in [
        (latest(), String::new()),
        (
            latest().report_skipped(),
            r#","extensions":{"skippedEvents":[{"count":2,"cause":"CONFLATED"}]}"#.to_owned(),
        ),
        (
            SharedOptions::new(1, Lag::Skip).report_skipped(),
            r#","extensions":{"skippedEvents":[{"count":2,"cause":"LAGGED"}]}"#.to_owned(),
        ),
    ] {
        let test = Test::new(options);
        let mut subscriber = test.subscribe(GROUPED);
        test.send_all(1..=3);
        assert_eq!(subscriber.next().unwrap(), expected(&notice));
        // It is told once.
        test.send(4);
        assert_eq!(
            subscriber.next().unwrap(),
            r#"{"data":{"price":{"number":4}}}"#
        );
    }
}

#[test]
fn the_newest_event_of_each_key_waits() {
    let test = Test::new(by_key(10).report_skipped());
    let mut all = test.each_kind();
    test.send_all([101, 201, 102, 301, 202]);
    assert_eq!(test.alive(), 2 * 3);
    // The keys came while nobody looked, so they are in the order of their newest events.
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(102, &[("CONFLATED", 2)]));
    }
    // One that waits keeps its place, and gets the newer event. One that was taken waits
    // anew, behind the others.
    test.send_all([103, 302, 104]);
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(302, &[("CONFLATED", 2)]));
        assert_eq!(subscriber.told(), told(202, &[]));
        assert_eq!(subscriber.told(), told(104, &[]));
        assert_eq!(subscriber.next(), None);
    }
    let stats = test.prices.stats();
    assert_eq!((stats.events_lagged, stats.events_conflated), (0, 2 * 4));
    drop(all);
    assert_eq!(test.alive(), 0);
}

/// Each number is sent to a subscriber that takes one event for each three that come.
#[test]
fn a_key_never_goes_back_and_never_starves() {
    let test = Test::new(by_key(8));
    let mut all = test.each_kind();
    let mut taken: [Vec<i32>; 4] = Default::default();
    let mut sent = Vec::new();
    for step in 0..60 {
        for more in [step, step * 7, 0] {
            // The key 0 has events all the time.
            let number = (more % 5) * 100 + step;
            test.send(number);
            sent.push(number);
        }
        for (subscriber, taken) in all.iter_mut().zip(&mut taken) {
            taken.push(subscriber.told().0);
        }
    }
    for (subscriber, taken) in all.iter_mut().zip(&mut taken) {
        taken.extend(subscriber.numbers());
        for key in 0..5 {
            let of_key = |all: &[i32]| -> Vec<i32> {
                let all = all.iter().copied();
                all.filter(|number| number / 100 == key).collect()
            };
            let (sent, taken) = (of_key(&sent), of_key(taken));
            assert!(taken.is_sorted_by(|a, b| a < b), "{taken:?}");
            assert_eq!(taken.last(), sent.last());
            assert!(taken.iter().all(|number| sent.contains(number)));
        }
        // Whatever comes meanwhile, a key is taken before as many others as there are.
        for waits in taken[5..60].windows(5) {
            let keys: std::collections::BTreeSet<_> = waits.iter().map(|it| it / 100).collect();
            assert!(keys.len() >= 4, "{waits:?}");
        }
    }
}

/// Two keys have an event for each answer, and one has a single event. That is behind both of
/// them, and still among the next three answers, as many as there may be keys.
#[test]
fn a_key_with_many_events_does_not_hold_up_another() {
    let test = Test::new(by_key(3));
    let mut all = test.each_kind();
    let expected = [200, 301, 202, 303, 204, 103, 306, 207];
    for (step, expected) in (0..).zip(expected) {
        test.send_all([200 + step, 300 + step]);
        if step == 3 {
            test.send(100 + step);
        }
        for subscriber in &mut all {
            assert_eq!(subscriber.told(), told(expected, &[]), "{step}");
        }
    }
}

/// The key 1 has the first event and also the last one. As all of them came since the subscriber
/// took one, only the last one counts for its place.
#[test]
fn keys_that_come_to_wait_together_are_in_the_order_of_their_newest_events() {
    let test = Test::new(by_key(3));
    let mut all = test.each_kind();
    test.send_all([101, 201, 301, 202, 102]);
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(301, &[]));
    }
    // From here on they have their places.
    test.send_all([103, 302, 203]);
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [203, 103, 302]);
    }
}

#[test]
fn a_subscriber_that_misses_a_key_is_too_far_behind() {
    let test = Test::new(by_key(2).report_skipped());
    let mut all = test.each_kind();
    test.send_all([101, 201, 301]);
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(201, &[("LAGGED", 1)]));
    }
    // The other one waits in the line of each, and is not kept any more either.
    test.send_all([401, 501]);
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(401, &[("LAGGED", 1)]));
        assert_eq!(subscriber.told(), told(501, &[]));
    }
    // What all have taken makes room without a loss.
    test.send_all([601, 701]);
    for subscriber in &mut all {
        assert_eq!(subscriber.told(), told(601, &[]));
        assert_eq!(subscriber.told(), told(701, &[]));
    }
    assert_eq!(test.prices.stats().events_lagged, 4);

    let key = |price: &Price| price.number / 100;
    let options = SharedOptions::new(100, Lag::End).delivery(Delivery::latest_by_key(2, key));
    let test = Test::new(options);
    let mut all = test.each_kind();
    // To replace an event is no loss.
    test.send_all([101, 201, 102]);
    assert!(all.iter_mut().all(|one| one.numbers() == [201, 102]));
    test.send_all([101, 201, 301]);
    for subscriber in &mut all {
        let json = subscriber.json();
        let code = &json["errors"][0]["extensions"]["code"];
        assert_eq!(*code, "SUBSCRIPTION_LAGGED");
        assert!(subscriber.is_over());
    }
    assert_eq!(test.alive(), 0);
}

const CENTS: [&str; 4] = [
    "subscription { price { cents } }",
    "subscription { price { cents own } }",
    "subscription { topic(id: 1) { cents } }",
    "subscription { topic(id: 1) { cents own } }",
];

/// The cents of all answers that are there, and `None` for an error.
fn cents(subscriber: &mut Subscriber) -> Vec<Option<i64>> {
    let mut all = Vec::new();
    while let Some(text) = subscriber.next() {
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let field = json["data"].as_object().unwrap().values().next().unwrap();
        assert_eq!(field["cents"].is_null(), json.get("errors").is_some());
        all.push(field["cents"].as_i64());
    }
    all
}

#[test]
fn the_same_answer_is_not_sent_again() {
    let test = Test::new(every().distinct());
    let mut all = CENTS.map(|query| test.subscribe(query));
    // Who asks for something else gets something else.
    let mut other = test.subscribe(GROUPED);
    for (at, cents) in (1..).zip([5, 5, 6, 6, 5, -1, -1, 5, 5]) {
        test.send_cents(at, cents);
    }
    let expected = [Some(5), Some(6), Some(5), None, None, Some(5)];
    for subscriber in &mut all {
        assert_eq!(cents(subscriber), expected);
    }
    assert_eq!(other.numbers(), (1..=9).collect::<Vec<_>>());
    // It goes on from the last one, not from the last event.
    test.send_cents(10, 5);
    test.send_cents(11, 7);
    assert!(all.iter_mut().all(|one| cents(one) == [Some(7)]));
}

#[test]
fn answers_are_compared_with_those_of_their_key() {
    let test = Test::new(by_key(10).distinct().report_skipped());
    let mut all = CENTS.map(|query| test.subscribe(query));
    for (number, price, sent) in [
        (101, 5, true),
        (201, 5, true),
        (102, 5, false),
        (202, 6, true),
        (103, 5, false),
        (104, 6, true),
    ] {
        test.send_cents(number, price);
        let expected: &[_] = if sent { &[Some(i64::from(price))] } else { &[] };
        assert!(all.iter_mut().all(|one| cents(one) == expected), "{number}");
    }
    // What was replaced is told with the next answer that is sent. One that is the same is not
    // skipped, as the client knows it.
    test.send_cents(105, 7);
    test.send_cents(106, 6);
    assert!(all.iter_mut().all(|one| cents(one).is_empty()));
    test.send_cents(107, 8);
    for subscriber in &mut all {
        let skipped = &subscriber.json()["extensions"]["skippedEvents"];
        let expected = serde_json::json!([{ "count": 1, "cause": "CONFLATED" }]);
        assert_eq!(*skipped, expected);
    }
}

/// The subscribers of a group have the same text with an extension in the schema and without
/// one: answers with an error, without a value, for the first time, once more, and after others
/// that were replaced.
#[test]
fn an_answer_is_the_same_with_an_extension_and_without_one() {
    const QUERY: &str = "subscription { price { cents } }";
    const NO_PRICE: &str = r#"{"errors":[{"message":"no price","locations":[{"line":1,"column":24}],"path":["price","cents"]}],"data":{"price":{"cents":null}}"#;
    let options = || by_key(10).distinct().report_skipped();
    let with_one = Test::new(options());
    let mut plain = Test::new(options());
    let subscription = Subscription {
        prices: plain.prices.clone(),
        topics: plain.topics.clone(),
    };
    plain.schema = Schema::build(Query, EmptyMutation, subscription)
        .document_cache(DocumentCacheOptions::default())
        .finish()
        .unwrap();
    for test in [with_one, plain] {
        let mut all = [test.subscribe(QUERY), test.subscribe(QUERY)];
        for (events, expected) in [
            (&[(101, 5)][..], Some(r#"{"data":{"price":{"cents":5}}}"#.to_owned())),
            (&[(102, 5)], None),
            // An error is sent each time, and so is what comes after it.
            (&[(103, -1)], Some(format!("{NO_PRICE}}}"))),
            (&[(104, -1)], Some(format!("{NO_PRICE}}}"))),
            (&[(105, 5)], Some(r#"{"data":{"price":{"cents":5}}}"#.to_owned())),
            // One of them is replaced. The answer to the other is known, so it is told later.
            (&[(106, 7), (107, 5)], None),
            (
                &[(108, 7), (109, 7), (110, 8)],
                Some(
                    r#"{"data":{"price":{"cents":8}},"extensions":{"skippedEvents":[{"count":3,"cause":"CONFLATED"}]}}"#
                        .to_owned(),
                ),
            ),
            (
                &[(111, 1), (112, -1)],
                Some(format!(
                    r#"{NO_PRICE},"extensions":{{"skippedEvents":[{{"count":1,"cause":"CONFLATED"}}]}}}}"#
                )),
            ),
        ] {
            for (number, cents) in events {
                test.send_cents(*number, *cents);
            }
            for subscriber in &mut all {
                assert_eq!(subscriber.next(), expected, "{events:?}");
                assert_eq!(subscriber.next(), None);
            }
            // Those that are replaced are not resolved, and the others are once.
            assert_eq!(test.take_calls(), [events[events.len() - 1].0]);
        }
        drop(all);
        assert_eq!((test.alive(), Tasks::count()), (0, 0));
    }
}

/// How long the one time is that is waited for.
fn waits_at_most_an_interval() {
    let waits = Clock::waits();
    assert_eq!(waits.len(), 1);
    assert!(!waits[0].is_zero() && waits[0] <= INTERVAL);
}

#[test]
fn an_event_waits_for_the_interval() {
    let test = Test::new(every().min_interval(INTERVAL).report_skipped());
    let mut all = [GROUPED, ALONE].map(|query| test.subscribe(query));
    let send = |number| test.prices.send(test.event(number, 1)).unwrap();
    assert_eq!(send(1).subscribers(), 2);
    assert!(all.iter_mut().all(|one| one.told() == told(1, &[])));
    // Nothing is held, so nothing waits.
    assert_eq!((Clock::waits(), Tasks::count()), (vec![], 0));

    for number in 2..=4 {
        assert_eq!(send(number).subscribers(), 2);
        assert!(all.iter_mut().all(|one| one.next().is_none()));
        assert_eq!((Tasks::count(), test.alive()), (1, 1));
        waits_at_most_an_interval();
    }
    // Nobody resolved those that were replaced.
    Clock::pass();
    test.take_calls();
    let expected = told(4, &[("PACED", 2)]);
    assert!(all.iter_mut().all(|one| one.told() == expected));
    assert_eq!(test.take_calls(), [4, 4]);
    // The task is gone, and the next interval has started.
    assert_eq!((Clock::waits(), Tasks::count()), (vec![], 0));
    send(5);
    assert!(all.iter_mut().all(|one| one.next().is_none()));
    waits_at_most_an_interval();
    Clock::pass();
    assert!(all.iter_mut().all(|one| one.told() == told(5, &[])));
    let stats = test.prices.stats();
    assert_eq!((stats.events_paced, stats.events_conflated), (2, 0));

    // Who leaves takes what is held along, and the task has nothing to do.
    send(6);
    assert_eq!((test.alive(), Tasks::count()), (1, 1));
    drop(all);
    Tasks::run();
    assert_eq!((test.alive(), Tasks::count()), (0, 0));
}

#[test]
fn each_key_has_its_interval() {
    let test = Test::new(by_key(2).min_interval(INTERVAL).report_skipped());
    let mut all = [GROUPED, ALONE].map(|query| test.subscribe(query));
    let send = |number| test.prices.send(test.event(number, 1));
    for number in [101, 201, 202, 102, 103] {
        send(number).unwrap();
        Clock::tick();
    }
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [101, 201]);
    }
    // There are as many keys as there may be. The others are as they were.
    let refused = send(301).unwrap_err();
    assert!(matches!(refused, NotSent::TooManyKeys(_)));
    assert_eq!(format!("{refused:?}"), "TooManyKeys(..)");
    assert_eq!(
        refused.to_string(),
        "there are events of too many keys within the interval"
    );
    assert_eq!(refused.into_event().number, 301);
    // The key that had an event first is the first to have the next one.
    Clock::pass();
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [103]);
    }
    Clock::pass();
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [202]);
    }
    assert_eq!((Clock::waits(), Tasks::count()), (vec![], 0));
}

/// The number of those that were replaced is that of the ones since it came.
#[test]
fn a_new_subscriber_is_not_told_of_what_was_before_it() {
    let test = Test::new(every().min_interval(INTERVAL).report_skipped());
    let mut first = test.subscribe(GROUPED);
    let send = |number| test.prices.send(test.event(number, 1)).unwrap();
    for number in 1..=3 {
        send(number);
    }
    assert_eq!(first.told(), told(1, &[("PACED", 1)]));
    let mut second = test.subscribe(GROUPED);
    let mut last = test.subscribe(ALONE);
    // It would have had the 3, as it was there when that was to be sent.
    send(4);
    assert_eq!(first.next(), None);
    Clock::pass();
    for subscriber in [&mut first, &mut second, &mut last] {
        assert_eq!(subscriber.told(), told(4, &[("PACED", 1)]));
    }
}

#[test]
fn a_hub_that_is_closed_sends_what_it_holds() {
    let test = Test::new(every().min_interval(INTERVAL));
    let mut all = test.each_kind();
    test.send_all([1, 2, 3]);
    Tasks::run();
    assert_eq!(Tasks::count(), 2);
    test.prices.close();
    test.topics.close();
    for subscriber in &mut all {
        assert_eq!(subscriber.told().0, 1);
        assert_eq!(subscriber.told().0, 3);
        assert!(subscriber.is_over());
    }
    assert_eq!((Clock::waits(), Tasks::count()), (vec![], 0));
    assert_eq!(test.alive(), 0);
}

/// Without a task nothing can be held, and nothing is lost either.
#[test]
fn what_no_task_waits_for_goes_out() {
    let test = Test::new(every().min_interval(INTERVAL));
    let mut all = test.each_kind();
    test.send_all([1, 2, 3]);
    assert!(all.iter_mut().all(|one| one.told().0 == 1));
    // The runtime shuts down.
    Tasks::drop_all();
    assert!(all.iter_mut().all(|one| one.told().0 == 3));
    // The hub forgot when the last event was, and starts anew.
    test.send(4);
    assert!(all.iter_mut().all(|one| one.told().0 == 4));
    test.send(5);
    assert!(all.iter_mut().all(|one| one.next().is_none()));
    // One task for each hub.
    assert_eq!(Clock::waits().len(), 2);
    Tasks::drop_all();

    #[derive(Clone)]
    struct Refuses;

    impl Spawn for Refuses {
        fn spawn_obj(&self, _: FutureObj<'static, ()>) -> Result<(), SpawnError> {
            Err(SpawnError::shutdown())
        }
    }

    let test = Test::with(Refuses, NoTimer, every().min_interval(INTERVAL));
    let mut alone = test.subscribe(ALONE);
    test.send_all([1, 2, 3]);
    assert_eq!(alone.numbers(), [1, 2, 3]);
}

#[test]
fn a_new_subscriber_gets_the_newest_event_first() {
    let test = Test::new(every().replay().report_skipped());
    test.send_all([1, 2]);
    // The one before is not kept.
    assert_eq!(test.alive(), 2);
    let mut all = KINDS.map(|query| test.start(query));
    assert!(all.iter_mut().all(|one| one.told() == told(2, &[])));
    assert!(all.iter_mut().all(|one| one.next().is_none()));
    assert_eq!(test.take_calls(), [2, 2, 2, 2]);
    // One that is in a group with the others has their answer.
    let mut late = test.start(GROUPED);
    assert_eq!(late.told(), told(2, &[]));
    assert!(test.take_calls().is_empty());
    // One that comes between two events gets both of them, once.
    test.send(3);
    let mut later = test.start(GROUPED);
    assert_eq!(later.next().unwrap(), r#"{"data":{"price":{"number":3}}}"#);
    test.send(4);
    assert_eq!(later.numbers(), [4]);
    assert_eq!(late.numbers(), [3, 4]);
    // It is there also after all are gone, for as long as the hub is.
    drop((late, later, all));
    assert_eq!(test.alive(), 2);
    let mut again = test.start(GROUPED);
    assert_eq!(again.numbers(), [4]);
    test.prices.close();
    test.topics.close();
    assert!(again.is_over());
    assert_eq!(test.alive(), 0);
}

#[test]
fn a_new_subscriber_gets_the_newest_event_of_each_key() {
    let test = Test::new(by_key(3).replay().report_skipped());
    test.send_all([101, 201, 102]);
    let mut all = KINDS.map(|query| test.start(query));
    // An event that is sent before it has looked replaces what was to come first.
    test.send_all([202, 301]);
    let mut late = test.start(GROUPED);
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [102, 202, 301]);
    }
    assert_eq!(late.numbers(), [102, 202, 301]);
    // As many keys are kept as may be, and nobody is behind for one that all have taken.
    test.send(401);
    assert_eq!(late.told(), told(401, &[]));
    let mut last = test.start(GROUPED);
    assert_eq!(last.numbers(), [202, 301, 401]);
}

/// What is held is not sent to anybody, and a new subscriber gets what was before.
#[test]
fn a_new_subscriber_does_not_get_what_is_held_too_early() {
    let test = Test::new(by_key(3).replay().min_interval(INTERVAL).report_skipped());
    let send = |number| test.prices.send(test.event(number, 1)).unwrap();
    // This goes on without subscribers.
    for number in 101..=103 {
        send(number);
    }
    Tasks::run();
    let mut first = test.start(GROUPED);
    assert_eq!(first.told(), told(101, &[]));
    assert_eq!(first.next(), None);
    send(104);
    let mut second = test.start(ALONE);
    Clock::pass();
    Tasks::run();
    let mut third = test.start(GROUPED);
    assert_eq!(first.told(), told(104, &[("PACED", 1)]));
    assert_eq!(second.told(), told(104, &[]));
    assert_eq!(third.told(), told(104, &[]));
    for subscriber in [&mut first, &mut second, &mut third] {
        assert_eq!(subscriber.next(), None);
    }
    // A hub that is left alone sends what it holds to those who come later.
    send(105);
    drop((first, second, third));
    assert_eq!(test.alive(), 2);
    Tasks::run();
    Clock::pass();
    Tasks::run();
    assert_eq!((test.alive(), Tasks::count()), (1, 0));
    assert_eq!(test.start(GROUPED).numbers(), [105]);
}

#[test]
fn a_new_subscriber_waits_with_its_group() {
    let test = Test::new(latest().replay());
    let later = "subscription { price { later } }";
    test.prices.send(test.event(1, 1)).unwrap();
    let mut first = test.subscribe(later);
    let mut second = test.subscribe(later);
    test.gate.add_permits(1);
    let text = r#"{"data":{"price":{"later":1}}}"#;
    assert_eq!(first.next().unwrap(), text);
    assert_eq!(second.next().unwrap(), text);
    assert_eq!(test.take_calls(), [1]);
    // The work ends with the last one that waits, though the event is kept.
    drop((first, second));
    let waiting = test.subscribe(later);
    assert_eq!(Tasks::count(), 1);
    drop(waiting);
    Tasks::run();
    assert_eq!((Tasks::count(), test.alive()), (0, 1));
}

/// Who has asked for the answer of an event gets it, also if there is a newer event by then.
#[test]
fn an_event_that_is_being_resolved_is_not_replaced() {
    let later = "subscription { price { later } }";
    let alone = "subscription { price { later own } }";
    let read = |subscriber: &mut Subscriber| {
        let text = subscriber.next()?;
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        json["data"]["price"]["later"].as_i64()
    };
    for (options, rest) in [
        (every(), vec![102, 201, 103]),
        (latest(), vec![103]),
        (by_key(10), vec![201, 103]),
        (by_key(10).min_interval(INTERVAL), vec![201]),
    ] {
        let test = Test::new(options);
        let mut all = [later, later, alone].map(|query| test.subscribe(query));
        let send = |number| test.prices.send(test.event(number, 1)).unwrap();
        send(101);
        assert!(all.iter_mut().all(|one| read(one).is_none()));
        for number in [102, 201, 103] {
            send(number);
        }
        // One resolves alone, and the others together.
        test.gate.add_permits(2);
        assert!(all.iter_mut().all(|one| read(one) == Some(101)));
        test.gate.add_permits(100);
        for subscriber in &mut all {
            let numbers: Vec<_> = std::iter::from_fn(|| read(subscriber)).collect();
            assert_eq!(numbers, rest);
        }
        // One that leaves while it waits leaves nothing.
        test.gate.forget_permits(100);
        drop(all);
        let waiting = test.subscribe(later);
        send(301);
        send(302);
        drop(waiting);
        Tasks::run();
        assert_eq!((test.alive(), Tasks::count()), (0, 0));
    }
}

/// An answer with errors is one for those who are there.
#[test]
fn a_new_subscriber_does_not_get_an_old_error() {
    let test = Test::new(every().replay());
    let send = |number, cents| test.prices.send(test.event(number, cents)).unwrap();
    send(1, -1);
    let mut first = test.start(CENTS[0]);
    assert_eq!(cents(&mut first), [None]);
    assert_eq!(test.take_calls(), [1]);
    let mut second = test.start(CENTS[0]);
    assert_eq!(cents(&mut second), [None]);
    assert_eq!(test.take_calls(), [1]);
    send(2, 3);
    assert_eq!(cents(&mut first), [Some(3)]);
    assert_eq!(cents(&mut second), [Some(3)]);
    let mut third = test.start(CENTS[0]);
    assert_eq!(cents(&mut third), [Some(3)]);
    assert_eq!(test.take_calls(), [2]);
}

/// Whoever comes while events are sent has all from the first one that it gets.
#[test]
fn nothing_is_lost_or_twice_between_the_newest_event_and_the_next() {
    const EVENTS: u32 = 5_000;
    let options = SharedOptions::new(EVENTS as usize, Lag::End).replay();
    let hub = SharedEvents::<u32>::new(Tasks, NoTimer, options);
    std::thread::scope(|scope| {
        let subscribers = [(); 4].map(|()| {
            scope.spawn(|| {
                let subscribe = |_| hub.subscribe();
                (0..200).map(subscribe).collect::<Vec<_>>()
            })
        });
        for number in 0..EVENTS {
            hub.send(number).unwrap();
        }
        let all = subscribers.map(|it| it.join().unwrap());
        hub.close();
        for events in all.into_iter().flatten() {
            let numbers = events.map(|event| *event.unwrap()).collect::<Vec<_>>();
            let numbers = numbers.now_or_never().unwrap();
            // One that came before the first event has all of them.
            let first = numbers[0];
            assert_eq!(numbers, (first..EVENTS).collect::<Vec<_>>());
        }
    });
}

const fn topic(id: i32) -> &'static str {
    match id {
        1 => "subscription { topic(id: 1) { number } }",
        2 => "subscription { topic(id: 2) { number } }",
        3 => "subscription { topic(id: 3) { number } }",
        _ => "subscription { topic(id: 4) { number } }",
    }
}

#[test]
fn the_events_of_a_topic_are_kept_without_subscribers() {
    let test = Test::new(every().replay().max_topics(2));
    let send = |id, number| test.topics.send(&id, test.event(number, 1)).unwrap();
    for (id, number) in [(1, 1), (2, 2), (1, 3)] {
        send(id, number);
    }
    // The one that was not used for the longest time makes room.
    send(3, 4);
    assert_eq!(test.alive(), 2);
    let mut one = test.start(topic(1));
    let mut three = test.start(topic(3));
    assert_eq!((one.numbers(), three.numbers()), (vec![3], vec![4]));
    // Those with subscribers do not.
    assert_eq!(send(2, 5).subscribers(), 0);
    assert_eq!(test.alive(), 2);
    let mut two = test.start(topic(2));
    let code = &two.json()["errors"][0]["extensions"]["code"];
    assert_eq!(*code, "TOO_MANY_SUBSCRIPTION_TOPICS");
    // Their events are still there when they are gone.
    drop(one);
    drop(three);
    assert_eq!(test.topics.stats().topics, 0);
    send(2, 6);
    let mut three = test.start(topic(3));
    assert_eq!(three.numbers(), [4]);
    drop(three);
    assert_eq!(test.start(topic(2)).numbers(), [6]);
    // One that nobody sent anything to is not kept, and takes the room of others only for as
    // long as it is there.
    for _ in 0..3 {
        drop(test.subscribe(topic(4)));
        drop(test.subscribe(topic(1)));
    }
    assert_eq!(test.alive(), 1);
    assert_eq!(test.start(topic(2)).numbers(), [6]);

    // To close it is to forget them.
    assert!(!test.topics.close_topic(&2));
    assert_eq!(test.alive(), 0);
    let mut two = test.subscribe(topic(2));
    send(2, 7);
    assert_eq!(two.numbers(), [7]);
    assert!(test.topics.close_topic(&2));
    assert!(two.is_over());
    assert_eq!(test.alive(), 0);
}

/// The answers of a group have a bound also where one event of each key is kept, and no event
/// goes for it.
#[test]
fn the_oldest_answers_go_if_they_are_too_long() {
    let text = "subscription { price { number text } }";
    let test = Test::new(by_key(10).max_bytes(200).report_skipped());
    let mut fast = test.subscribe(text);
    let mut slow = test.subscribe(text);
    let send = |number| test.prices.send(test.event(number, 1)).unwrap();
    for number in [101, 201, 301] {
        send(number);
    }
    // Each of them has more than 60 bytes, and less than 100.
    assert_eq!(fast.numbers(), [101, 201, 301]);
    for number in [101, 201, 301] {
        assert_eq!(slow.told(), told(number, &[]));
    }
    // The first one is resolved once more.
    assert_eq!(test.take_calls(), [101, 201, 301, 101]);
    assert_eq!(test.alive(), 0);

    // The same if it is for those who come later.
    let test = Test::new(by_key(10).replay().max_bytes(200).report_skipped());
    let mut first = test.subscribe(text);
    let send = |number| test.prices.send(test.event(number, 1)).unwrap();
    for number in [101, 201, 301] {
        send(number);
    }
    assert_eq!(first.numbers(), [101, 201, 301]);
    test.take_calls();
    let mut second = test.start(text);
    assert_eq!(second.numbers(), [101, 201, 301]);
    assert_eq!(test.take_calls(), [101]);
    assert_eq!(test.prices.stats().events_lagged, 0);
}

/// An answer that has errors is not for those who come later. The next one of the event is, for
/// as long as it is not known to have some too.
#[test]
fn who_comes_later_waits_for_the_work_that_is_done_again() {
    let test = Test::new(by_key(10).replay().max_bytes(200));
    let query = "subscription { price { cents later text } }";
    let (mut quick, mut slow) = (test.subscribe(query), test.subscribe(query));
    for (number, cents) in [(101, -1), (201, 1), (301, 1)] {
        test.gate.add_permits(1);
        test.prices.send(test.event(number, cents)).unwrap();
        assert!(quick.next().is_some());
    }
    test.take_calls();
    // The answer to the first event is gone, and nobody else has yet to take it.
    assert_eq!(slow.next(), None);
    let mut later = test.start(query);
    assert_eq!(later.next(), None);
    assert_eq!(test.take_calls(), [101, 101]);
    test.gate.add_permits(1);
    let answer = slow.next().unwrap();
    assert!(answer.contains("no price"), "{answer}");
    assert_eq!(later.next().unwrap(), answer);
}

/// What one subscriber remembers of its answers does not make another one forget its own.
#[test]
fn long_answers_of_one_group_do_not_repeat_those_of_another() {
    let test = Test::new(every().max_bytes(200).distinct());
    let mut long = test.subscribe("subscription { price { number a: text b: text } }");
    let mut short = test.subscribe("subscription { price { text } }");
    test.send(1);
    assert!(long.next().is_some());
    assert!(short.next().is_some());
    test.send(2);
    assert!(long.next().is_some());
    assert_eq!(short.next(), None);
}

/// A subscriber is behind only if it cannot have the newest event of a key any more.
#[test]
fn who_can_have_the_newest_of_each_key_is_not_behind() {
    let key = |price: &Price| price.number / 100;
    let options = SharedOptions::new(100, Lag::End).delivery(Delivery::latest_by_key(3, key));
    let test = Test::new(options);
    let (mut quick, mut slow) = (test.each_kind(), test.each_kind());
    let next =
        |all: &mut [Subscriber; 4]| -> [i32; 4] { std::array::from_fn(|at| all[at].told().0) };
    test.send_all([301, 101, 201]);
    assert_eq!(next(&mut quick), [301; 4]);
    test.send_all([102]);
    assert_eq!(next(&mut quick), [102; 4]);
    // The quick ones wait for 201 when that is let go of, and then there is 202. The place for
    // it is that of 102, which only the slow ones have yet to get.
    test.send_all([401, 501, 202]);
    for one in &mut quick {
        assert_eq!(one.numbers(), [202, 401, 501]);
    }
    for one in &mut slow {
        let json = one.json();
        let code = &json["errors"][0]["extensions"]["code"];
        assert_eq!(*code, "SUBSCRIPTION_LAGGED");
        assert!(one.is_over());
    }
}

#[test]
fn the_notice_has_the_cause_of_each_event() {
    let test = Test::new(by_key(2).report_skipped());
    let mut all = test.each_kind();
    test.send_all([101, 201, 202, 203, 301]);
    for one in &mut all {
        assert_eq!(one.told(), told(203, &[("LAGGED", 1), ("CONFLATED", 2)]));
        assert_eq!(one.told(), told(301, &[]));
    }
    let stats = test.prices.stats();
    assert_eq!((stats.events_lagged, stats.events_conflated), (2, 4));
    // Of a key that comes again there is a newer event.
    test.send_all([401, 501, 601, 402]);
    for one in &mut all {
        assert_eq!(one.told(), told(601, &[("LAGGED", 1), ("CONFLATED", 1)]));
        assert_eq!(one.told(), told(402, &[]));
    }
    // So there is if the older one was in the line, where the key keeps its place.
    test.send_all([101, 201]);
    for one in &mut all {
        assert_eq!(one.told(), told(101, &[]));
    }
    test.send_all([301, 401, 202]);
    for one in &mut all {
        assert_eq!(one.told(), told(202, &[("LAGGED", 1), ("CONFLATED", 1)]));
        assert_eq!(one.told(), told(401, &[]));
    }
}

/// A timer whose first time is over at once, and no other one ever.
#[derive(Clone, Default)]
struct TooEarly(Arc<Mutex<Vec<Duration>>>);

impl Timer for TooEarly {
    fn delay(&self, duration: Duration) -> futures_util::future::BoxFuture<'static, ()> {
        let mut asked = self.0.lock().unwrap();
        asked.push(duration);
        match asked.len() {
            1 => Box::pin(std::future::ready(())),
            _ => Box::pin(std::future::pending()),
        }
    }
}

/// What the timer says is only that it is time to look.
#[test]
fn a_timer_that_is_too_early_lets_nothing_out() {
    let timer = TooEarly::default();
    let test = Test::with(Tasks, timer.clone(), latest().min_interval(INTERVAL));
    let mut subscriber = test.subscribe(GROUPED);
    test.prices.send(test.event(1, 1)).unwrap();
    test.prices.send(test.event(2, 1)).unwrap();
    assert_eq!(subscriber.numbers(), [1]);
    let asked = timer.0.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert!(asked.iter().all(|it| *it > INTERVAL / 2 && *it <= INTERVAL));
}

/// An event that is sent while the topics are closed is refused as one after that.
#[test]
fn an_event_that_meets_the_end_is_given_back() {
    type Prices = SharedTopics<i32, i32>;
    let topics = Arc::new(std::sync::OnceLock::<Prices>::new());
    let closes = topics.clone();
    // This is after the topic was found, and before the event is in it.
    let key = move |event: &i32| {
        match *event {
            2 => closes.get().unwrap().close(),
            3 => assert!(closes.get().unwrap().close_topic(&1)),
            _ => {}
        }
        0
    };
    let options = SharedOptions::new(1, Lag::Skip).delivery(Delivery::latest_by_key(1, key));
    topics.set(Prices::new(Tasks, NoTimer, options)).unwrap();
    let topics = topics.get().unwrap();
    let mut subscriber = topics.subscribe(&1);
    assert_eq!(topics.send(&1, 1).unwrap().subscribers(), 1);
    // The end of one topic is not that of all.
    assert_eq!(topics.send(&1, 3).unwrap().subscribers(), 0);
    assert_eq!(
        *subscriber.next().now_or_never().unwrap().unwrap().unwrap(),
        1
    );
    assert!(subscriber.next().now_or_never().unwrap().is_none());
    let mut subscriber = topics.subscribe(&1);
    match topics.send(&1, 2) {
        Err(NotSent::Closed(event)) => assert_eq!(event, 2),
        sent => panic!("{sent:?}"),
    }
    assert!(subscriber.next().now_or_never().unwrap().is_none());
}

/// A topic can end between two looks at it, and the event goes to the one that there is then. It
/// is the same event, whose key is known.
#[test]
fn the_key_of_an_event_is_asked_for_once() {
    type Prices = SharedTopics<i32, i32>;
    let topics = Arc::new(std::sync::OnceLock::<Prices>::new());
    let member = Arc::new(Mutex::new(None));
    let asked = Arc::new(AtomicUsize::new(0));
    let (all, last, count) = (topics.clone(), member.clone(), asked.clone());
    let key = move |_: &i32| {
        count.fetch_add(1, Ordering::Relaxed);
        // The last subscriber leaves, and another one comes.
        drop(last.lock().unwrap().take());
        *last.lock().unwrap() = Some(all.get().unwrap().subscribe(&1));
        0
    };
    let options = SharedOptions::new(1, Lag::Skip).delivery(Delivery::latest_by_key(1, key));
    topics.set(Prices::new(Tasks, NoTimer, options)).unwrap();
    let topics = topics.get().unwrap();
    *member.lock().unwrap() = Some(topics.subscribe(&1));
    assert_eq!(topics.send(&1, 7).unwrap().subscribers(), 1);
    assert_eq!(asked.load(Ordering::Relaxed), 1);
    let mut member = member.lock().unwrap().take().unwrap();
    let event = member.next().now_or_never().unwrap().unwrap().unwrap();
    assert_eq!(*event, 7);
}

#[test]
fn nothing_is_kept_for_those_who_left() {
    for options in [
        every(),
        latest(),
        by_key(10),
        by_key(10).min_interval(INTERVAL),
        latest().min_interval(INTERVAL).distinct(),
    ] {
        let test = Test::new(options);
        let mut all = test.each_kind();
        test.send_all([101, 201, 102, 301, 202, 203]);
        all[0].next().unwrap();
        all[3].next().unwrap();
        test.send_all([103, 302]);
        assert!(test.alive() > 0);
        drop(all);
        Tasks::run();
        assert_eq!((test.alive(), Tasks::count()), (0, 0));
        // A new one starts from here.
        let mut again = test.subscribe(GROUPED);
        test.send(401);
        assert_eq!(again.numbers(), [401]);
    }
}

/// A stream that no field shares has no answers, so it does not go on as if the option were not
/// there.
#[test]
fn a_plain_stream_is_refused_if_an_option_is_about_answers() {
    for options in [every().distinct(), every().report_skipped()] {
        let test = Test::new(options);
        let mut plain = test.start("subscription { plain { number } }");
        let refused = plain.json();
        assert_eq!(refused["data"], serde_json::Value::Null);
        let error = &refused["errors"][0];
        assert_eq!(error["extensions"]["code"], "SUBSCRIPTION_NOT_SHARED");
        assert!(plain.is_over());

        let mut events = test.prices.subscribe();
        let first = events.next().now_or_never().unwrap().unwrap();
        let code = first.err().and_then(|err| err.code);
        assert_eq!(code, Some(ErrorCode::SubscriptionNotShared));
        // It has left, so nothing is kept for it.
        assert_eq!(test.prices.stats().members, 0);
        assert!(events.next().now_or_never().unwrap().is_none());

        // The other fields of the hub go on.
        let mut shared = test.subscribe(GROUPED);
        test.send(1);
        assert_eq!(shared.told(), told(1, &[]));
    }
}

/// A stream that no field shares goes by the same rules.
#[test]
fn a_plain_stream_gets_the_same_events() {
    let test = Test::new(by_key(10).replay());
    test.send_all([101, 201, 102]);
    let events = test.prices.subscribe();
    // One that is still to come first is replaced in its place.
    test.send_all([202, 301]);
    let events = events.map(|event| event.unwrap().number);
    test.prices.send(test.event(203, 1)).unwrap();
    let mut plain = test.start("subscription { plain { number } }");
    assert_eq!(plain.numbers(), [102, 301, 203]);
    test.send(102);
    assert_eq!(
        plain.next().unwrap(),
        r#"{"data":{"plain":{"number":102}}}"#
    );
    test.prices.close();
    let numbers = events.collect::<Vec<_>>().now_or_never().unwrap();
    assert_eq!(numbers, [203, 102, 301]);
}

#[test]
fn the_key_is_asked_once_before_anything_changes() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let key = move |price: &Price| {
        seen.lock().unwrap().push(price.number);
        assert!(price.number >= 0, "this is what the test is about");
        price.number / 100
    };
    let options = SharedOptions::new(1, Lag::Skip)
        .delivery(Delivery::latest_by_key(4, key))
        .distinct()
        .min_interval(INTERVAL);
    let test = Test::new(options);
    let send = |number| test.prices.send(test.event(number, 1));
    // Nobody is there.
    send(1).unwrap();
    assert!(asked.lock().unwrap().is_empty());
    let mut all = [GROUPED, ALONE].map(|query| test.subscribe(query));
    send(101).unwrap();
    assert!(catch_unwind(AssertUnwindSafe(|| send(-1))).is_err());
    send(201).unwrap();
    test.prices.close();
    for subscriber in &mut all {
        assert_eq!(subscriber.numbers(), [101, 201]);
    }
    assert_eq!(*asked.lock().unwrap(), [101, -1, 201]);
}

/// With a runtime, its clock and a client.
#[cfg(feature = "tokio")]
#[tokio::test(start_paused = true)]
async fn a_client_gets_the_newest_prices() {
    use futures_util::stream;
    use graphql_turbo::{
        http::WebSocketProtocols,
        runtime::{TokioSpawner, TokioTimer},
    };

    let options = by_key(10)
        .min_interval(Duration::from_secs(1))
        .replay()
        .distinct()
        .report_skipped();
    let spawner = TokioSpawner::current;
    let prices = SharedEvents::new(spawner(), TokioTimer::default(), options.clone());
    let subscription = Subscription {
        prices: prices.clone(),
        topics: SharedTopics::new(spawner(), TokioTimer::default(), options),
    };
    let schema = Schema::build(Query, EmptyMutation, subscription).finish();
    let (seen, gate) = (Arc::default(), Arc::new(Semaphore::new(0)));
    let send = |number| {
        let (seen, gate) = (Arc::clone(&seen), Arc::clone(&gate));
        let price = Price {
            number,
            cents: number,
            seen,
            gate,
        };
        prices.send(price).unwrap();
    };
    send(101);
    let query =
        r#"{"type":"subscribe","id":"1","payload":{"query":"subscription { price { number } }"}}"#;
    let messages = [r#"{"type":"connection_init"}"#, query];
    let messages = stream::iter(messages).chain(stream::pending());
    let protocol = WebSocketProtocols::GraphqlTransportWs;
    let mut socket = socket::Socket::new(schema.unwrap(), messages, protocol);
    let mut next = async || match socket.next().await.unwrap() {
        http::WsMessage::Text(text) => text,
        other => panic!("{other:?}"),
    };
    assert_eq!(next().await, r#"{"type":"connection_ack"}"#);
    let message = |payload: &str| format!(r#"{{"id":"1","type":"next","payload":{payload}}}"#);
    let first = next().await;
    let same = |text: &str, expected: &str| {
        let read = |text| serde_json::from_str::<serde_json::Value>(text).unwrap();
        assert_eq!(read(text), read(&message(expected)));
    };
    same(&first, r#"{"data":{"price":{"number":101}}}"#);
    // The clock of the runtime goes on once all wait, and brings the last of these.
    (102..=104).for_each(send);
    let last = r#"{"data":{"price":{"number":104}},"extensions":{"skippedEvents":[{"count":2,"cause":"PACED"}]}}"#;
    same(&next().await, last);
}

#[cfg(feature = "tokio")]
#[path = "support/socket.rs"]
#[allow(dead_code)]
mod socket;
