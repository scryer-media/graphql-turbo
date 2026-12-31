// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

//! The limits of a schema, each in one row.

/// All that a schema limits. Each row has the default, what
/// [`LimitMode::SafeMax`](crate::LimitMode::SafeMax) has at least, and the setter with its
/// documentation. `limit_table!(name)` gives the rows to the macro `name`, which makes one
/// thing of all of them.
///
/// - `refused` is what a request is refused for. Such a row begins with the variant of
///   [`LimitKind`](crate::LimitKind), and the codes of the errors about it: the first is the
///   one of the report. A `number` can be up to `most`, or `finish` refuses the schema, and
///   is no more than `cut`. An `optional` one is a number or none.
/// - `of_a_value` is for a single value. A scalar refuses it, so there is no report.
/// - `setting` only says how a request is worked on. No request is refused for it.
/// - `unreported` is what a request is refused for too, but it is not in the report and has no
///   [`LimitKind`](crate::LimitKind).
/// - `fixed` has no setter. Such a row says itself what goes beyond it, if anything does.
/// - `of_a_directive` is for a single directive. The check of the document refuses it, so there
///   is no report.
macro_rules! limit_table {
    ($then:path) => {
        $then! {
            refused
            {
                /// What the query costs, of `limit_complexity`.
                Complexity = "COMPLEXITY" => QueryTooComplex;
                optional complexity = None, safe None;
                /// Set the maximum complexity a query can have. By default, there is no
                /// limit.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_complexity(2)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a: value b: value c: value }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::QueryTooComplex));
                /// # });
                /// ```
                fn limit_complexity(complexity);
            }
            {
                /// How deep the fields are nested, of `limit_depth`.
                Depth = "DEPTH" => QueryTooDeep;
                optional depth = None, safe None;
                /// Set the maximum depth a query can have. By default, there is no limit.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn me(&self) -> Query { Query }
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_depth(2)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ me { me { value } } }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::QueryTooDeep));
                /// # });
                /// ```
                fn limit_depth(depth);
            }
            {
                /// The aliases of an operation, of `limit_aliases`.
                Aliases = "ALIASES" => AliasLimitExceeded;
                optional aliases = None, safe None;
                /// Set the maximum amount of aliases a query can have. By default, there is
                /// no limit.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_aliases(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a: value b: value }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::AliasLimitExceeded));
                /// # });
                /// ```
                fn limit_aliases(max_aliases);
            }
            {
                /// How many fields with selections are in each other, of `limit_recursive_depth`.
                RecursiveDepth = "RECURSIVE_DEPTH" => RecursionLimitExceeded;
                // How many fields are in each other at most besides the last one, unless the
                // schema says otherwise. Each is polled by the one that it is in, so they
                // are on the stack together while the last one runs, with what the
                // extensions have there for each.
                //
                // In `SafeMax`: the default. Each level takes up to 28 KiB of the stack
                // without optimizations, and 32 of them with all directives half of the 2
                // MiB of a thread.
                number recursive_depth = 32, safe 32, most MOST_RECURSIVE_DEPTH;
                /// Set how many fields with selections can be in each other. (default: 32)
                ///
                /// Fragments do not count: a field is as deep in one as with the fragment written
                /// out. [`limit_nested_selections`](Self::limit_nested_selections) is for both.
                ///
                /// The fields are on the stack together, with what each extension that has
                /// [`Extension::resolve`](crate::extensions::Extension::resolve) takes there. So it
                /// can be 32 at most, or 256 with the feature `grow-stack`, which adds to the stack
                /// where that is needed. `finish` returns
                /// [`SchemaError::LimitTooLarge`](crate::SchemaError::LimitTooLarge) for more. Beyond
                /// 128, raise [`limit_nested_selections`](Self::limit_nested_selections) as well.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn me(&self) -> Query { Query }
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_recursive_depth(2)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ me { me { me { value } } } }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::RecursionLimitExceeded));
                /// # });
                /// ```
                fn limit_recursive_depth(depth);
            }
            {
                /// How many selection sets are in each other, of fields and of fragments, of
                /// `limit_nested_selections`.
                NestedSelections = "NESTED_SELECTIONS" => TooManyNestedSelections;
                // How many selection sets are in each other at most, of fields and of
                // fragments, unless the schema says otherwise. A client that has a fragment
                // for each of its components gets to several times the fields.
                //
                // In `SafeMax`: the default. The levels of fragments are not there any more
                // when a field runs, but while the document is read and checked: up to 7.4
                // KiB each without optimizations. Those of fragments with `@defer` are, but no
                // more than 16 of them, see `MOST_PARTS`.
                number nested_selections = 128, safe 128, most MOST_NESTED_SELECTIONS;
                /// Set how many selection sets can be in each other, of fields, of inline fragments
                /// and of fragments that are spread. (default: 128)
                ///
                /// Those of fields have a limit of their own,
                /// [`limit_recursive_depth`](Self::limit_recursive_depth). An operation with more is
                /// refused with the code
                /// [`ErrorCode::TooManyNestedSelections`](crate::ErrorCode::TooManyNestedSelections).
                ///
                /// It can be 128 at most, or 512 with the feature `grow-stack`. `finish` returns
                /// [`SchemaError::LimitTooLarge`](crate::SchemaError::LimitTooLarge) for more.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn me(&self) -> Query { Query }
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_nested_selections(2)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ me { ... { ... { value } } } }").await;
                /// let error = &response.errors[0];
                /// assert_eq!(error.code, Some(ErrorCode::TooManyNestedSelections));
                /// # });
                /// ```
                fn limit_nested_selections(depth);
            }
            {
                /// The selections of an operation with its fragments written out, of
                /// `limit_selections`.
                Selections = "SELECTIONS" => TooManySelections;
                // How many selections an operation has at most with its fragments written
                // out, unless the schema says otherwise. How a field is resolved is worked
                // out for each place it is asked for in, so this bounds the time and the
                // memory of that.
                //
                // In `SafeMax`: how a selection is resolved takes up to 450 bytes. It counts
                // for each type of the objects that it is on.
                number selections = 50_000, safe 500_000;
                /// Set how many selections an operation may have with its fragments written
                /// out. (default: 50,000)
                ///
                /// A fragment counts each time it is spread, so a short query can have a lot
                /// of them. One with more is refused with the code
                /// [`ErrorCode::TooManySelections`](crate::ErrorCode::TooManySelections). The
                /// requests of a batch count together.
                ///
                /// Those on an interface or a union count again for each type of object that the
                /// data has there. If these are too many the response has the same error, and no
                /// data.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_selections(3)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ ...F ...F } fragment F on Query { a: value b: value }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManySelections));
                /// # });
                /// ```
                fn limit_selections(max_selections);
            }
            {
                /// The items of a document, of `limit_document_items`.
                DocumentItems = "DOCUMENT_ITEMS" => TooManyDocumentItems;
                // How many items a document has at most, or those of a batch together,
                // unless the schema says otherwise.
                //
                // In `SafeMax`: an item takes up to 500 bytes in the document and to check
                // it.
                number document_items = ItemBudget::DEFAULT, safe 1_000_000;
                /// Set how many items a document may have. (default: 50,000)
                ///
                /// These are its operations and fragments, and what is in them, without the fragments
                /// written out: the selections, variables, arguments and directives, the items of lists,
                /// the fields of input objects, and the lists of a type. One takes up to a few hundred
                /// bytes, however short its text is. A document with more is refused with the code
                /// [`ErrorCode::TooManyDocumentItems`](crate::ErrorCode::TooManyDocumentItems) while it is
                /// parsed. The documents that are parsed for a batch count together, and what is in the
                /// variables of a request does not count.
                ///
                /// [`Request::parsed_query`](crate::Request::parsed_query) knows no schema, and goes by
                /// the default. If that is more than the schema allows, the schema refuses the request.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_document_items(3)
                ///     .finish()
                ///     .unwrap();
                /// assert!(schema.execute("{ a: value b: value }").await.is_ok());
                /// let response = schema.execute("{ a: value b: value c: value }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyDocumentItems));
                /// # });
                /// ```
                fn limit_document_items(max_items);
            }
            {
                /// The directives in one place, of `limit_directives`.
                Directives = "DIRECTIVES" => DirectiveLimitExceeded;
                // How many directives there are in one place at most, unless the schema says
                // otherwise.
                //
                // In `SafeMax`: they are some of `document_items`, and checked in one pass.
                // `nested_directives` is for those that run inside of each other.
                number directives = 32, safe usize::MAX;
                /// Set the maximum number of directives in one place: on a field, a fragment, a
                /// spread of one, a variable or the operation. (default: 32)
                ///
                /// It is checked before the rules of the validation, so a request with too many
                /// has the error of the limit only, and none about each that is repeated.
                ///
                /// A field can have no more custom directives than
                /// [`limit_nested_directives`](Self::limit_nested_directives) allows either.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_directives(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ value @skip(if: false) @include(if: true) }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::DirectiveLimitExceeded));
                /// # });
                /// ```
                fn limit_directives(max_directives);
            }
            {
                /// The custom directives of fields that run inside of each other, of
                /// `limit_nested_directives`.
                NestedDirectives = "NESTED_DIRECTIVES" => TooManyNestedDirectives;
                // How many custom directives of fields run inside of each other at most,
                // unless the schema says otherwise. Each polls what it is around, so they
                // are on the stack together. Without optimizations 32 levels of nested
                // lists, with an extension that is told of each and with 64 of these that do
                // nothing, take about 0.9 MiB on a static schema, of the 2 MiB of a thread.
                // An argument as deep as JSON can be takes up to 1.6 MiB, whatever the
                // limits are. `tests/stack_size.rs` and `tests/stack_depth.rs` hold the
                // limits.
                //
                // In `SafeMax`: the default. They are on the stack together with the levels.
                number nested_directives = 64, safe 64;
                /// Set how many custom directives of fields can run inside of each other: those of a
                /// field, of the field that it is in, and so on. `@include` and `@skip` do not
                /// count. (default: 64)
                ///
                /// The resolver of a field, with all that is in it, runs inside of each of its
                /// directives, so these are on the stack together. If the value is too large, or a
                /// directive has much on the stack itself, that overflows, first in a build without
                /// optimizations. An operation with more is refused with the code
                /// [`ErrorCode::TooManyNestedDirectives`](crate::ErrorCode::TooManyNestedDirectives).
                fn limit_nested_directives(max_directives);
            }
            {
                /// How deep the lists of an introspection query are nested, of
                /// `limit_introspection_depth`.
                IntrospectionDepth = "INTROSPECTION_DEPTH" => IntrospectionTooDeep;
                // How many lists of an introspection query are in each other at most, unless
                // the schema says otherwise. See [`Walk::introspection_lists`].
                //
                // In `SafeMax`: only the response gets longer, and `response_bytes` ends
                // that. The levels are some of `recursive_depth`.
                number introspection_depth = 2, safe usize::MAX;
                /// Set how many lists of an introspection query may be in each other.
                /// (default: 2)
                ///
                /// The fields `fields`, `interfaces`, `possibleTypes` and `inputFields` lead
                /// from a type to others and back, and multiply the types with each level. The
                /// queries of tools need one. More than this is refused with the code
                /// [`ErrorCode::IntrospectionTooDeep`](crate::ErrorCode::IntrospectionTooDeep).
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_introspection_depth(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ __schema { types { fields { type { fields { name } } } } } }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::IntrospectionTooDeep));
                /// # });
                /// ```
                fn limit_introspection_depth(max_depth);
            }
            {
                /// The steps that the validation takes to compare fields and to calculate the
                /// complexity of those on interfaces, of `limit_field_comparisons`.
                FieldComparisons = "FIELD_COMPARISONS" => TooManyFieldComparisons, TooManyComplexityCalculations;
                // How many steps the comparison of fields takes at most, unless the schema
                // says otherwise. A document takes a few for each selection.
                //
                // In `SafeMax`: what is remembered of 10,000,000 steps takes little, and
                // they take some tenths of a second.
                number comparisons = 1_000_000, safe 10_000_000;
                /// Set how much fields may be compared with each other. (default: 1,000,000)
                ///
                /// Fields with one name in the response have to be the same, also those of
                /// different fragments. That takes a few steps for each selection and one for
                /// each value of the arguments that are compared, but there are documents that
                /// merge ever new combinations of them. A field that is selected on an interface
                /// takes one for each further object that calculates its complexity. Validation
                /// refuses what takes more steps than this, with the code
                /// [`ErrorCode::TooManyFieldComparisons`](crate::ErrorCode::TooManyFieldComparisons), or
                /// [`ErrorCode::TooManyComplexityCalculations`](crate::ErrorCode::TooManyComplexityCalculations)
                /// if it is one of the objects that takes the last step.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn me(&self) -> Query { Query }
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_field_comparisons(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ me { a: value } me { b: value } }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyFieldComparisons));
                /// # });
                /// ```
                fn limit_field_comparisons(max_comparisons);
            }
            {
                /// The errors of the validation, of `limit_validation_errors`.
                ValidationErrors = "VALIDATION_ERRORS" => TooManyValidationErrors;
                // How many errors a response has of the validation at most, unless the
                // schema says otherwise. Without a limit there can be one for each pair of
                // an operation and a fragment.
                //
                // In `SafeMax`: an error takes up to 3 KiB with what it is about.
                number errors = 100, safe 100_000;
                /// Set the maximum number of validation errors in a response. (default: 100)
                ///
                /// The validation stops at the next one, and an error with the code
                /// [`ErrorCode::TooManyValidationErrors`](crate::ErrorCode::TooManyValidationErrors)
                /// comes after the others.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_validation_errors(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a b c }").await;
                /// assert_eq!(response.errors.len(), 2);
                /// assert_eq!(
                ///     response.errors[1].code,
                ///     Some(ErrorCode::TooManyValidationErrors)
                /// );
                /// # });
                /// ```
                fn limit_validation_errors(max_errors);
            }
            {
                /// The values that the arguments of a request take at once, of `limit_input_values`.
                InputValues = "INPUT_VALUES" => TooManyInputValues;
                // How many input values the resolvers of a request hold at once at most, beyond
                // what it brings itself, unless the schema says otherwise. One takes up to 64 bytes while a field runs, and 4
                // in a list of `i32`. What is read into a Rust type that takes more counts
                // for each 64 bytes of it. A list of 1,000 ids to filter by for each of 250
                // objects is as many.
                //
                // In `SafeMax`: a value takes up to 180 bytes in a list of short JSON lists,
                // and 290 in lists that have nothing but another list.
                number input_values = 250_000, safe 10_000_000;
                /// Set how many input values the resolvers of a request may hold at once.
                /// (default: 250,000)
                ///
                /// This is for memory. The value of a variable is read wherever the variable is
                /// used, and each argument for each object whose field has it, so the resolvers
                /// that wait at the same time can have a lot more than the request has. Once a
                /// resolver is done, what its arguments took is there for others again.
                /// Text counts for each 64 bytes, and so does the memory that a list or an argument
                /// takes for input objects, by the size of their Rust type.
                ///
                /// What a request brings itself comes on top of the limit: one value for each item of its
                /// document, as [`limit_document_items`](Self::limit_document_items) counts them, and the
                /// values of its variables, once. Spaces, comments and the length of a text in the query
                /// bring nothing. Nor does what the query does not say, such as the defaults of an input
                /// object and the memory that a large one takes: these are of the limit.
                ///
                /// The check of the variables and the validation count what they go through, each
                /// for itself and up to the same number; the validation counts
                /// an input object for each 4 fields of its type as well. A single value for a list
                /// counts for each list that is made around it,
                /// and the default of a field for each input object that leaves the field out.
                /// A field whose arguments take more has an error with the code
                /// [`ErrorCode::TooManyInputValues`](crate::ErrorCode::TooManyInputValues), and
                /// the request is refused if its validation does. The requests of a batch
                /// count together in each of these, and may have the limit once and what each of them brings.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn count(&self, numbers: Vec<i32>) -> usize {
                /// #         tokio::task::yield_now().await;
                /// #         numbers.len()
                /// #     }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_input_values(10)
                ///     .finish()
                ///     .unwrap();
                /// let response = {
                ///     let query = "query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
                ///     let variables = Variables::from_value(value!({ "n": (vec![1; 100]) }));
                ///     schema.execute(Request::new(query).variables(variables))
                /// }.await;
                /// // The document has 7 items, and the list counts for 101 with its numbers. So the
                /// // resolvers may hold 10 + 7 + 101 = 118 values. Each of them waits with 101, and the
                /// // second one is too many.
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputValues));
                /// # });
                /// ```
                fn limit_input_values(max_values);
            }
            {
                /// The errors of fields, of `limit_execution_errors`.
                ExecutionErrors = "EXECUTION_ERRORS" => TooManyExecutionErrors;
                // How many errors of fields a response has at most, unless the schema says
                // otherwise. There can be one for each field in each item of a list.
                //
                // In `SafeMax`: one with a path of 32 levels takes up to 2.9 KiB.
                number execution_errors = 10_000, safe 500_000;
                /// Set how many errors of fields a response has at most. (default: 10,000)
                ///
                /// A field that fails in each item of a list has an error for each. The
                /// operation ends with the next one, and is answered with the code
                /// [`ErrorCode::TooManyExecutionErrors`](crate::ErrorCode::TooManyExecutionErrors),
                /// a few of the errors, and without `data`. What a mutation did until then is
                /// done. The requests of a batch count together, and each event of a
                /// subscription for itself: that one has null then, and the next ones come.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn fails(&self) -> Result<Option<i32>> { Err("no".into()) }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_execution_errors(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a: fails b: fails }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyExecutionErrors));
                /// # });
                /// ```
                fn limit_execution_errors(max_errors);
            }
            {
                /// How long a response is, of `limit_response_bytes`.
                ResponseBytes = "RESPONSE_BYTES" => ResponseTooLarge, TooManyLookaheadSelections;
                // How long a response is at most, unless the schema says otherwise.
                //
                // In `SafeMax`: the text takes up to twice its length while it grows. What
                // waits to be a part of it comes on top.
                number response_bytes = 64 * 1024 * 1024, safe 256 * 1024 * 1024, cut $crate::validation::Limits::MOST_BYTES;
                /// Set how many bytes a response may have. (default: 64 MiB)
                ///
                /// A short query can ask for one long text again and again, or for a list in
                /// each item of a list. The operation ends when the response gets longer than
                /// this, and it is answered with the code
                /// [`ErrorCode::ResponseTooLarge`](crate::ErrorCode::ResponseTooLarge) and
                /// without `data`. What a mutation did until then is done. The errors count as
                /// well, the extensions of the response do not, and in a dynamic schema the
                /// length is an estimate that is a little less. The requests of a batch count
                /// together, and each event of a subscription for itself: one that is too long
                /// has null and the error, and the next ones come.
                ///
                /// The selections that resolvers look at, with a [`Lookahead`](crate::Lookahead) or a
                /// [`SelectionField`](crate::SelectionField), count a byte each once a request has looked
                /// at 1,048,576 of them. An operation that has room for its response but not for these is
                /// answered with
                /// [`ErrorCode::TooManyLookaheadSelections`](crate::ErrorCode::TooManyLookaheadSelections).
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn text(&self) -> String { "a".repeat(600) }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_response_bytes(1_000)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a: text b: text }").await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::ResponseTooLarge));
                /// # });
                /// ```
                fn limit_response_bytes(max_bytes);
            }
            of_a_value
            {
                [#[cfg(feature = "big-numbers")]]
                /// How many digits a `BigInt` and a `BigDecimal` may have.
                digits = crate::types::BIG_NUMBER_DIGITS, safe 1_000_000;
                /// Set how many digits an argument of the scalars
                /// [`BigInt`](crate::BigInt) and [`BigDecimal`](crate::BigDecimal) may have,
                /// default is 4,096.
                ///
                /// They are counted without an exponent, so `1e3` has four. What a resolver
                /// returns has no limit.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn same(&self, value: BigInt) -> BigInt { value }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_big_number_digits(4)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute(r#"{ same(value: "12345") }"#).await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
                /// # });
                /// ```
                fn limit_big_number_digits(max_digits);
            }
            {
                []
                /// How many bytes a `Bytes` may stand for.
                bytes = crate::types::BYTES_LIMIT, safe u32::MAX;
                /// Set how many bytes the text of an argument of the scalar
                /// [`Bytes`](crate::Bytes) may stand for, default is 16 MiB.
                ///
                /// Text for more is refused before it is decoded. What a resolver returns has
                /// no limit. The size of a request over HTTP has a limit of its own, which is
                /// 16 MiB too: raise both.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn len(&self, data: Bytes) -> usize { data.0.len() }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_decoded_bytes(3)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute(r#"{ a: len(data: "Zm9v") }"#).await;
                /// assert!(response.is_ok());
                /// let response = schema.execute(r#"{ a: len(data: "Zm9vYg==") }"#).await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
                /// # });
                /// ```
                fn limit_decoded_bytes(max_bytes);
            }
            setting
            {
                /// How many fields and items of a request wait at once, or of a batch of them, unless the
                /// schema says otherwise. Items of lists and fields of objects that come after them are
                /// not begun before some of these are there. Each list and each object has one that waits
                /// even so, or it would not go on.
                waiting: usize = 2 * 1024;
                /// Set how many fields and items of a request may wait at once. (default: 2,048)
                ///
                /// Each that waits has a future in memory, and nothing in the response yet. While so
                /// many of them wait, no further item of a list or field of an object is begun, unless
                /// none of that list or object waits. The next ones are begun as some of these are
                /// done. So this never refuses a request, and the response is the same. The requests of
                /// a batch count together, and so do the operations of a WebSocket connection, each of
                /// which may still have a few that wait.
                ///
                /// The same is done, whatever this is set to, while the objects that wait take
                /// 128 MiB.
                ///
                /// What a `DataLoader` is asked for later is in a later batch, so a low number gives it
                /// smaller batches.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_waiting(1)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute("{ a: value b: value }").await;
                /// assert!(response.is_ok());
                /// # });
                /// ```
                fn limit_waiting(max_waiting);
            }
            of_a_directive
            {
                [#[cfg(feature = "incremental-delivery")]]
                /// How many bytes the `label` of a `@defer` or `@stream` may have.
                //
                // In `SafeMax`: each copy of it counts for `response_bytes`.
                label_bytes = 1024, safe usize::MAX;
                /// Set how many bytes the `label` of a `@defer` or `@stream` may have, default is
                /// 1,024.
                ///
                /// The label is sent with the path of each object or list that has something
                /// left. These count for
                /// [`limit_response_bytes`](Self::limit_response_bytes).
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn value(&self) -> i32 { 1 }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_label_bytes(4)
                ///     .finish()
                ///     .unwrap();
                /// let response = schema.execute(r#"{ ... @defer(label: "later") { value } }"#).await;
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::BadUserInput));
                /// # });
                /// ```
                fn limit_label_bytes(max_bytes);
            }
            unreported
            {
                /// How many input values the resolvers of a request read in all.
                //
                // `input_values` is for the memory and this for the time: a resolver that
                // returns gives its values back, and the next one reads the same variable
                // again. It is 40 times what they may hold at once, and with a list of 1,000 ids
                // it is what a field of 10,000 objects reads.
                //
                // In `SafeMax`: 40 times what they may hold at once there. That takes 40 times as
                // long as the default, and is less than a `u32` can count.
                input_reads = 10_000_000, safe 400_000_000 => TooManyInputReads;
                /// Set how many input values the resolvers of a request may read in all.
                /// (default: 10,000,000)
                ///
                /// This is for time, as [`limit_input_values`](Self::limit_input_values) is for
                /// memory. A list in a variable is read again by each field that takes it, and for
                /// each object that has the field. If the resolvers return at once they never hold
                /// much, but a short query can have one long list read tens of thousands of times.
                /// The default is enough for a field that takes a list of 1,000 ids and is resolved
                /// for nearly 10,000 objects. Raise it if your clients need more.
                ///
                /// With [`LimitMode::SafeMax`](crate::LimitMode::SafeMax) it is the larger of this and
                /// 400,000,000. Both numbers are 40 times those of `limit_input_values`.
                ///
                /// The values count as they do there, and are not given back. What the request
                /// brings itself comes on top of the limit, once. An argument that is a single
                /// number, a boolean, an enum or a text of less than 64 bytes does not count: it
                /// takes no more than its field.
                ///
                /// A field whose arguments go beyond it has an error with the code
                /// [`ErrorCode::TooManyInputReads`](crate::ErrorCode::TooManyInputReads), and so has
                /// each one after it that takes more than such a single value. The requests of a
                /// batch count together, and each event of a subscription for itself. A number
                /// beyond 4,294,967,295 is no limit.
                ///
                /// ```
                /// use graphql_turbo::*;
                /// # struct Query;
                /// # #[Object]
                /// # impl Query {
                /// #     async fn count(&self, numbers: Vec<i32>) -> usize { numbers.len() }
                /// # }
                ///
                /// # tokio::runtime::Runtime::new().unwrap().block_on(async {
                /// let schema = Schema::build(Query, EmptyMutation, EmptySubscription)
                ///     .limit_input_reads(50)
                ///     .finish()
                ///     .unwrap();
                /// let query = "query($n: [Int!]!) { a: count(numbers: $n) b: count(numbers: $n) }";
                /// let variables = Variables::from_value(value!({ "n": (vec![1; 100]) }));
                /// let response = schema.execute(Request::new(query).variables(variables)).await;
                /// // The list counts for 101 with its numbers. The request brings it once, and to
                /// // read it for the second field as well is more than 50.
                /// assert_eq!(response.errors[0].code, Some(ErrorCode::TooManyInputReads));
                /// # });
                /// ```
                fn limit_input_reads(max_values);
            }
            fixed
            {
                /// How much memory the objects that wait have before no others are begun next to them, and
                /// those that go on do with less. An object with twenty fields takes about 2 KiB until all
                /// of them are there, so this is for as many as may wait and all but the deepest of what
                /// these are in. Those with something left for `@defer` or `@stream` count until it is
                /// sent. Once three quarters are taken, nothing more is left for later.
                held: usize = 128 * 1024 * 1024;
            }
            {
                /// The most memory that a request takes for no other reason than that others like it took
                /// as much, beyond what it has in its response so far. There is no more than a little
                /// for each object of a query, but a short query can have thousands of them.
                ahead: usize = 1024 * 1024;
            }
            {
                /// How many selections the resolvers of a request look at before it counts. A thousand
                /// objects that each look at a thousand are as many.
                looked_at: u32 = 1024 * 1024;
            }
            {
                /// How much of a document of any size the validation may go through for all of its
                /// operations. A request that needs more than this and `walk_per_entry` is refused
                /// with [`ErrorCode::TooManyFragmentVisits`](crate::ErrorCode::TooManyFragmentVisits).
                walk_least: usize = 1_000_000;
            }
            {
                /// How often it may go through each thing in a larger one beyond `walk_least`.
                walk_per_entry: usize = 8;
            }
            {
                /// Whether what is below `__schema` and `__type` counts for neither the depth nor
                /// the complexity. The setter is `exempt_introspection`.
                exempt_introspection: bool = false;
            }
        }
    };
}

/// What differs between a `number` and an `optional` limit.
macro_rules! limit_shape {
    (type number) => { usize };
    (type optional) => { Option<usize> };
    (set number $value:expr) => { $value };
    (set optional $value:expr) => { Some($value) };
    (get number $value:expr) => { Some($value) };
    (get optional $value:expr) => { $value };
    (larger number $one:expr, $other:expr) => {
        if $one > $other { $one } else { $other }
    };
    // No number is larger than none.
    (larger optional $one:expr, $other:expr) => {
        match ($one, $other) {
            (Some(one), Some(other)) => Some(if one > other { one } else { other }),
            _ => None,
        }
    };
}

/// The setters of the limits, for a builder that has `limits_mut`.
macro_rules! limit_setters {
    (
        refused $({
            $(#[$kind_doc:meta])*
            $kind:ident = $wire:literal => $($code:ident),+;
            $shape:ident $field:ident = $default:expr, safe $safe:expr
                $(, most $most:path)? $(, cut $cut:path)?;
            $(#[$doc:meta])*
            fn $setter:ident($arg:ident);
        })*
        of_a_value $({
            [$(#[$cfg:meta])*]
            $(#[$value_doc:meta])*
            $value:ident = $value_default:expr, safe $value_safe:expr;
            $(#[$value_setter_doc:meta])*
            fn $value_setter:ident($value_arg:ident);
        })*
        setting $({
            $(#[$own_doc:meta])*
            $own:ident: $own_type:ty = $own_default:expr;
            $(#[$own_setter_doc:meta])*
            fn $own_setter:ident($own_arg:ident);
        })*
        of_a_directive $({
            [$(#[$part_cfg:meta])*]
            $(#[$part_doc:meta])*
            $part:ident = $part_default:expr, safe $part_safe:expr;
            $(#[$part_setter_doc:meta])*
            fn $part_setter:ident($part_arg:ident);
        })*
        unreported $({
            $(#[$total_doc:meta])*
            $total:ident = $total_default:expr, safe $total_safe:expr => $total_code:ident;
            $(#[$total_setter_doc:meta])*
            fn $total_setter:ident($total_arg:ident);
        })*
        fixed $($fixed:tt)*
    ) => {
        $(
            $(#[$doc])*
            #[must_use]
            pub fn $setter(mut self, $arg: usize) -> Self {
                $(let $arg = $arg.min($cut);)?
                self.limits_mut().$field = $crate::limit_table::limit_shape!(set $shape $arg);
                self
            }
        )*
        $(
            $(#[$cfg])*
            $(#[$value_setter_doc])*
            #[must_use]
            pub fn $value_setter(mut self, $value_arg: u32) -> Self {
                self.limits_mut().input.$value = $value_arg;
                self
            }
        )*
        $(
            $(#[$own_setter_doc])*
            #[must_use]
            pub fn $own_setter(mut self, $own_arg: $own_type) -> Self {
                self.limits_mut().$own = $own_arg;
                self
            }
        )*
        $(
            $(#[$part_cfg])*
            $(#[$part_setter_doc])*
            #[must_use]
            pub fn $part_setter(mut self, $part_arg: usize) -> Self {
                self.limits_mut().$part = $part_arg;
                self
            }
        )*
        $(
            $(#[$total_setter_doc])*
            #[must_use]
            pub fn $total_setter(mut self, $total_arg: usize) -> Self {
                self.limits_mut().$total = $total_arg;
                self
            }
        )*
    };
}

pub(crate) use limit_setters;
pub(crate) use limit_shape;
pub(crate) use limit_table;
