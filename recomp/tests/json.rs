use f3recomp::base::json::{self, Json, Tree, json};

fn parse_ok(source: &str) -> Json {
    json::parse(source).unwrap_or_else(|message| panic!("{source}: {message}"))
}

#[test]
fn serialize() {
    assert_eq!(
        json::to_string(&Json::String(
            "a\"b\\c\n\r\t\u{8}\u{c}\u{1}\u{1f} \u{e9}".to_string()
        )),
        r#""a\"b\\c\n\r\t\b\f\u0001\u001f é""#
    );
    assert_eq!(
        json::to_string(&json!([
            null,
            true,
            false,
            -7,
            i64::MAX,
            1.5,
            3.0,
            parse_ok("[1e999]")[0]
        ])),
        "[null,true,false,-7,9223372036854775807,1.5,3,null]"
    );
    assert_eq!(
        json::to_string(&json!({"a": [1, {"b": []}, {}], "c": "d"})),
        r#"{"a":[1,{"b":[]},{}],"c":"d"}"#
    );
    assert_eq!(json::to_string(&json!({"a\"b": 0})), r#"{"a\"b":0}"#);
    assert_eq!(json::to_string(&json::hex(0x400a)), r#""0x00400a""#);
    assert_eq!(
        json::to_string(&json!({"z": 1, "a": 2, "m": 3})),
        r#"{"z":1,"a":2,"m":3}"#
    );
    assert_eq!(
        json::to_string(&json!([0.1, 1e20, 1e15, -0.0, 123456789012345678.0])),
        "[0.10000000000000001,1e+20,1000000000000000,-0,1.2345678901234568e+17]"
    );
}

#[test]
fn parse_values() {
    assert_eq!(parse_ok(" \n[ 1 ,\t2 ]\r\n"), json!([1, 2]));
    assert_eq!(
        parse_ok("[0,-12,3000,1.5,-0.25,1E3,9223372036854775807,-9223372036854775808]"),
        json!([0, -12, 3000, 1.5, -0.25, 1000.0, i64::MAX, i64::MIN])
    );
    assert_eq!(
        parse_ok("18446744073709551616"),
        json!(1.8446744073709552e19)
    );
    assert_eq!(parse_ok("[null,true,false]"), json!([null, true, false]));
    assert_eq!(
        parse_ok(r#"{"a":[{"b":null}],"c":{}}"#),
        json!({"a": [{"b": null}], "c": {}})
    );
}

#[test]
fn duplicate_keys_keep_order() {
    let tree = json::parse_tree(r#"{"a":1,"a":2}"#).unwrap();
    assert_eq!(
        tree,
        Tree::Object(vec![("a".into(), Tree::Int(1)), ("a".into(), Tree::Int(2))])
    );
    assert_eq!(tree.to_string(), r#"{"a":1,"a":2}"#);
    assert_eq!(tree.member("a"), Some(&Tree::Int(1)));
    let value = parse_ok(r#"{"a":1,"a":2}"#);
    assert_eq!(
        json::member(&value, "a"),
        Some(&json!(1)),
        "the working type keeps the first entry"
    );
}

#[test]
fn tree_matches_working_type() {
    let source = r#"{"a":[1,{"b":[]},{}],"c":"d\\n","e":[0.5,3.0,-7,9223372036854775807,1e999]}"#;
    let tree = json::parse_tree(source).unwrap();
    assert_eq!(tree.to_string(), json::to_string(&parse_ok(source)));
    assert_eq!(tree.clone().into_json(), parse_ok(source));
    assert_eq!(
        json::parse_tree(&tree.to_string()).unwrap().to_string(),
        tree.to_string()
    );
}

#[test]
fn parse_strings() {
    assert_eq!(
        parse_ok(r#""\"\\\/\b\f\n\r\t""#),
        json!("\"\\/\u{8}\u{c}\n\r\t")
    );
    assert_eq!(parse_ok(r#""\u00e9\u20AC""#), json!("\u{e9}\u{20ac}"));
    assert_eq!(parse_ok(r#""\ud83d\ude00""#), json!("\u{1f600}"));
    assert_eq!(parse_ok("\"\u{e9}\""), json!("\u{e9}"));
}

#[test]
fn syntax_errors() {
    let rejects = |source: &str| {
        if let Ok(value) = json::parse(source) {
            panic!("{source:?} parsed as {}", json::to_string(&value));
        }
    };
    for source in [
        "",
        " ",
        "{",
        "[1,]",
        "[1 2]",
        "{\"a\" 1}",
        "{\"a\":}",
        "{a:1}",
        "tru",
        "nul",
        "\"abc",
        "\"\\x\"",
        "\"\\u12\"",
        "\"\\ud83d\"",
        "\"\\ude00\"",
        "\"a\nb\"",
        "1 2",
        "01",
        "-",
        "1.",
        "1e",
        "[1]]",
        "'a'",
        "{\"a\":1,}",
    ] {
        rejects(source);
    }
    let message = json::parse("[1,x]").unwrap_err();
    assert!(message.contains("offset 3"), "{message}");
    rejects(&"[".repeat(600));
}

#[test]
fn round_trip() {
    let values = [
        json!(null),
        json!(true),
        json!(0),
        json!(-1),
        json!(1_000_000_000_000_i64),
        json!(i64::MAX),
        json!(0.5),
        json!(-1234.5678),
        json!(""),
        json!("tab\t\"quote\" \\ slash \u{1} \u{e9} \u{1f600}"),
        json!([]),
        json!({}),
        json!({"rows": [{"pc": 0x400, "text": "move.l d0,(a0)+"}, {"pc": 0x402, "ok": false}], "empty": null, "nested": [[[]]]}),
    ];
    for value in values {
        assert_eq!(
            parse_ok(&json::to_string(&value)),
            value,
            "{}",
            json::to_string(&value)
        );
    }
}

#[test]
fn member() {
    let value = json!({"a": 1, "b": null});
    assert_eq!(json::member(&value, "a"), Some(&json!(1)));
    assert_eq!(json::member(&value, "b"), Some(&json!(null)));
    assert_eq!(json::member(&value, "c"), None);
    assert_eq!(json::member(&json!([]), "a"), None);
}
