use super::*;

#[test]
fn a_hook_has_a_name_in_snake_case_and_a_type_name() {
    for (name, snake, pascal) in [
        ("allowedDomain", "allowed_domain", "AllowedDomain"),
        ("allowed_domain", "allowed_domain", "AllowedDomain"),
        ("noHTTPName", "no_http_name", "NoHttpName"),
        ("HTTPCheck", "http_check", "HttpCheck"),
        ("line2Is", "line2_is", "Line2Is"),
        ("a_1", "a_1", "A_1"),
        ("a1", "a1", "A1"),
        ("_x", "_x", "_X"),
        ("x__y", "x__y", "X_Y"),
        ("x", "x", "X"),
    ] {
        assert_eq!((snake_case(name).as_str(), pascal_case(&snake_case(name)).as_str()), (snake, pascal), "{name}");
    }
}
