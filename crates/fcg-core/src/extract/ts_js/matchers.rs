use tree_sitter::Node;

/// Whether `object` chains off `expect(..)`: `expect(x).not`, `expect.element(x)`.
pub(super) fn is_expectation(mut object: Node<'_>, src: &[u8]) -> bool {
    let mut called = false;
    loop {
        let next = match object.kind() {
            "call_expression" => {
                called = true;
                object.child_by_field_name("function")
            }
            "member_expression" => object.child_by_field_name("object"),
            "identifier" => return called && object.utf8_text(src) == Ok("expect"),
            _ => None,
        };
        let Some(next) = next else {
            return false;
        };
        object = next;
    }
}
