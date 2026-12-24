use graphql_turbo::*;

/// The size of a "thing".
#[derive(Enum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Small,
    /// Not \small\.
    Large,
    #[graphql(name = "XL", deprecation = "use LARGE")]
    ExtraLarge,
}

#[derive(InputObject)]
pub struct Filter {
    pub name: String,
    #[graphql(default = 2, validator(maximum = 9))]
    pub count: i32,
    pub size: Option<Size>,
}

#[derive(OneofObject)]
pub enum Key {
    Id(i32),
    Name(String),
}

#[derive(NewType)]
pub struct Meters(pub i32);

pub struct Rgb(pub u32);

#[Scalar]
impl ScalarType for Rgb {
    fn parse(value: Value) -> InputValueResult<Self> {
        match value {
            Value::String(text) => Ok(Rgb(u32::from_str_radix(text.trim_start_matches('#'), 16)?)),
            value => Err(InputValueError::expected_type(value)),
        }
    }

    fn to_value(&self) -> Value {
        Value::String(format!("#{:06x}", self.0))
    }
}
