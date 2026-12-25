// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

#![cfg(feature = "resolvers")]

use graphql_turbo::*;

#[tokio::test]
pub async fn test_enum_type() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    enum MyEnum {
        A,
        B,
    }

    #[derive(InputObject)]
    struct MyInput {
        value: MyEnum,
    }

    struct Root {
        value: MyEnum,
    }

    #[Object]
    impl Root {
        async fn value(&self) -> MyEnum {
            self.value
        }

        async fn test_arg(&self, input: MyEnum) -> MyEnum {
            input
        }

        async fn test_input<'a>(&self, input: MyInput) -> MyEnum {
            input.value
        }
    }

    let schema = Schema::new(Root { value: MyEnum::A }, EmptyMutation, EmptySubscription).unwrap();
    let query = r#"{
            value
            testArg(input: A)
            testInput(input: {value: B})
        }"#
    .to_owned();
    assert_eq!(
        schema.execute(&query).await.data,
        value!({
            "value": "A",
            "testArg": "A",
            "testInput": "B",
        })
    );
}

#[tokio::test]
pub async fn test_enum_derive_and_item_attributes() {
    use serde::Deserialize;

    #[derive(Deserialize, Debug, Enum, Copy, Clone, Eq, PartialEq)]
    enum Test {
        #[serde(alias = "Other")]
        Real,
    }

    #[derive(Deserialize, PartialEq, Debug)]
    #[allow(dead_code)]
    struct TestStruct {
        value: Test,
    }

    assert_eq!(
        from_value::<TestStruct>(value!({"value": "Other"})).unwrap(),
        TestStruct { value: Test::Real }
    );
}

#[tokio::test]
pub async fn test_remote_enum() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    #[graphql(remote = "remote::RemoteEnum")]
    enum LocalEnum {
        A,
        B,
        C,
    }

    mod remote {
        pub enum RemoteEnum {
            A,
            B,
            C,
        }
    }

    let _: remote::RemoteEnum = LocalEnum::A.into();
    let _: LocalEnum = remote::RemoteEnum::A.into();
}

#[tokio::test]
pub async fn test_display() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq)]
    #[graphql(display)]
    enum MyEnum {
        A,
        #[graphql(name = "bbb")]
        B,
        C,
    }

    assert_eq!(MyEnum::A.to_string(), "A");
    assert_eq!(MyEnum::B.to_string(), "bbb");
    assert_eq!(MyEnum::C.to_string(), "C");
}

/// A variant is found by its place among the variants, unless it has a number.
#[tokio::test]
async fn names_of_numbered_variants() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    enum Plain {
        First,
        Second,
        #[graphql(name = "LAST")]
        Third,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[repr(i8)]
    enum Numbered {
        High = 100,
        Next,
        Low = -3,
    }

    fn check<T: resolver_utils::EnumType + InputType + std::fmt::Debug>(names: [&str; 3]) {
        assert_eq!(T::NAMES, names);
        for (value, name) in T::VALUES.iter().zip(names) {
            let named = Value::Enum(Name::new(name));
            assert_eq!(value.name(), name);
            assert_eq!(value.to_value().unwrap(), named);
            assert_eq!(T::parse(Some(named)).ok().unwrap(), *value);
        }
        assert!(T::parse(Some(Value::Enum(Name::new("OTHER")))).is_err());
        assert!(T::parse(Some(Value::from(1))).is_err());
        assert!(T::parse(None).is_err());
    }
    check::<Plain>(["FIRST", "SECOND", "LAST"]);
    check::<Numbered>(["HIGH", "NEXT", "LOW"]);
}

/// An enum written by hand, with tables that do not agree, has no more variants than
/// both.
#[test]
fn enum_by_hand() {
    #[derive(Copy, Clone, Eq, PartialEq, Debug)]
    struct Odd(u8);

    impl resolver_utils::EnumType for Odd {
        const NAMES: &'static [&'static str] = &["ONE", "THREE", "FIVE"];
        const VALUES: &'static [Self] = &[Self(1), Self(3)];
    }

    #[Scalar]
    impl ScalarType for Odd {
        fn parse(value: Value) -> InputValueResult<Self> {
            resolver_utils::parse_enum(value)
        }

        fn to_value(&self) -> Value {
            resolver_utils::enum_value(*self)
        }
    }

    let parse = |name| <Odd as InputType>::parse(Some(Value::Enum(Name::new(name))));
    assert_eq!(parse("THREE").ok(), Some(Odd(3)));
    assert!(parse("FIVE").is_err());
    assert_eq!(resolver_utils::EnumType::name(Odd(3)), "THREE");
    assert_eq!(resolver_utils::EnumType::name(Odd(5)), "");
}

/// Whatever a value looks like in memory, its name is the one of its variant.
#[tokio::test]
async fn enums_of_every_size() {
    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    enum Alone {
        Only,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[repr(u32)]
    enum Wide {
        Low = 7,
        High = 4_000_000_000,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[repr(i8)]
    enum Signed {
        Less = -128,
        Same = 0,
        More = 127,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[repr(align(8))]
    enum Padded {
        Left,
        Right = 200,
    }

    #[derive(Enum, Copy, Clone, Eq, PartialEq, Debug)]
    #[rustfmt::skip]
    enum Many {
        Aa, Ab, Ac, Ad, Ae, Af, Ag, Ah, Ai, Aj, Ak, Al, Ba, Bb, Bc,
        Bd, Be, Bf, Bg, Bh, Bi, Bj, Bk, Bl, Ca, Cb, Cc, Cd, Ce, Cf,
        Cg, Ch, Ci, Cj, Ck, Cl, Da, Db, Dc, Dd, De, Df, Dg, Dh, Di,
        Dj, Dk, Dl, Ea, Eb, Ec, Ed, Ee, Ef, Eg, Eh, Ei, Ej, Ek, El,
        Fa, Fb, Fc, Fd, Fe, Ff, Fg, Fh, Fi, Fj, Fk, Fl, Ga, Gb, Gc,
        Gd, Ge, Gf, Gg, Gh, Gi, Gj, Gk, Gl, Ha, Hb, Hc, Hd, He, Hf,
        Hg, Hh, Hi, Hj, Hk, Hl, Ia, Ib, Ic, Id, Ie, If, Ig, Ih, Ii,
        Ij, Ik, Il, Ja, Jb, Jc, Jd, Je, Jf, Jg, Jh, Ji, Jj, Jk, Jl,
        Ka, Kb, Kc, Kd, Ke, Kf, Kg, Kh, Ki, Kj, Kk, Kl, La, Lb, Lc,
        Ld, Le, Lf, Lg, Lh, Li, Lj, Lk, Ll, Ma, Mb, Mc, Md, Me, Mf,
        Mg, Mh, Mi, Mj, Mk, Ml, Na, Nb, Nc, Nd, Ne, Nf, Ng, Nh, Ni,
        Nj, Nk, Nl, Oa, Ob, Oc, Od, Oe, Of, Og, Oh, Oi, Oj, Ok, Ol,
        Pa, Pb, Pc, Pd, Pe, Pf, Pg, Ph, Pi, Pj, Pk, Pl, Qa, Qb, Qc,
        Qd, Qe, Qf, Qg, Qh, Qi, Qj, Qk, Ql, Ra, Rb, Rc, Rd, Re, Rf,
        Rg, Rh, Ri, Rj, Rk, Rl, Sa, Sb, Sc, Sd, Se, Sf, Sg, Sh, Si,
        Sj, Sk, Sl, Ta, Tb, Tc, Td, Te, Tf, Tg, Th, Ti, Tj, Tk, Tl,
        Ua, Ub, Uc, Ud, Ue, Uf, Ug, Uh, Ui, Uj, Uk, Ul, Va, Vb, Vc,
        Vd, Ve, Vf, Vg, Vh, Vi, Vj, Vk, Vl, Wa, Wb, Wc, Wd, We, Wf,
        Wg, Wh, Wi, Wj, Wk, Wl, Xa, Xb, Xc, Xd, Xe, Xf, Xg, Xh, Xi,
        Xj, Xk, Xl, Ya, Yb, Yc, Yd, Ye, Yf, Yg, Yh, Yi, Yj, Yk, Yl,
    }

    #[derive(SimpleObject)]
    struct Query {
        alone: Alone,
        wide: Vec<Wide>,
        signed: [Signed; 3],
        padded: Vec<Padded>,
        many: Vec<Many>,
        none: Option<Many>,
        some: Option<Alone>,
    }

    fn check<T: resolver_utils::EnumType + InputType + std::fmt::Debug>(count: usize) {
        assert_eq!(T::VALUES.len(), count);
        for (value, name) in T::VALUES.iter().zip(T::NAMES) {
            let named = Value::Enum(Name::new(name));
            assert_eq!(value.name(), *name);
            assert_eq!(InputType::to_value(value).unwrap(), named);
            assert_eq!(T::parse(Some(named)).ok().unwrap(), *value);
        }
    }
    check::<Alone>(1);
    check::<Wide>(2);
    check::<Signed>(3);
    check::<Padded>(2);
    check::<Many>(300);

    let query = Query {
        alone: Alone::Only,
        wide: vec![Wide::High, Wide::Low],
        signed: [Signed::More, Signed::Less, Signed::Same],
        padded: vec![Padded::Right, Padded::Left],
        many: vec![Many::Aa, Many::Yl],
        none: None,
        some: Some(Alone::Only),
    };
    let schema = Schema::new(query, EmptyMutation, EmptySubscription).unwrap();
    let answer = schema
        .execute("{ alone wide signed padded many none some }")
        .await
        .into_result()
        .unwrap();
    assert_eq!(
        answer.data,
        value!({
            "alone": "ONLY",
            "wide": ["HIGH", "LOW"],
            "signed": ["MORE", "LESS", "SAME"],
            "padded": ["RIGHT", "LEFT"],
            "many": ["AA", "YL"],
            "none": null,
            "some": "ONLY",
        })
    );
}
