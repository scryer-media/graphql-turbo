/// An error can occur when building dynamic schema
#[derive(Debug, Eq, PartialEq)]
pub struct SchemaError(pub String);

impl std::fmt::Display for SchemaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchemaError {}

impl<T: Into<String>> From<T> for SchemaError {
    fn from(err: T) -> Self {
        SchemaError(err.into())
    }
}
