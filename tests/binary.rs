use bytes::Bytes;
use graphql_turbo::*;

#[tokio::test]
pub async fn test_batch_request() {
    struct Query;

    #[Object]
    impl Query {
        async fn data(&self) -> Bytes {
            Bytes::from_static(b"abcdef")
        }
    }

    let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    assert_eq!(
        schema.execute("{ data }").await.into_result().unwrap().data,
        value!({
            "data": Bytes::from_static(b"abcdef"),
        })
    );
}
