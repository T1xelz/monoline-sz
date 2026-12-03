//! Bodies of one-method classes written by hand.

use super::Body;

/// Pool: 1 "T", 2 Class T, 3 "java/lang/Object", 4 Class Object, 5 "m",
/// 6 the descriptor, 7 "Code", 8 `"StackMapTable"`, 9 "s", 10 String "s".
fn class(descriptor: &str, code: &[u8], stack_map: Option<&[u8]>) -> Vec<u8> {
    let mut out = vec![0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 52, 0, 11];
    for text in [
        "T",
        "java/lang/Object",
        "m",
        descriptor,
        "Code",
        "StackMapTable",
        "s",
    ] {
        out.push(1);
        out.extend_from_slice(&u16::try_from(text.len()).expect("short").to_be_bytes());
        out.extend_from_slice(text.as_bytes());
        match text {
            "T" => out.extend_from_slice(&[7, 0, 1]),
            "java/lang/Object" => out.extend_from_slice(&[7, 0, 3]),
            "s" => out.extend_from_slice(&[8, 0, 9]),
            _ => {}
        }
    }
    // public super, this T, super Object, no interfaces or fields, one static method.
    out.extend_from_slice(&[0, 0x21, 0, 2, 0, 4, 0, 0, 0, 0, 0, 1]);
    out.extend_from_slice(&[0, 0x09, 0, 5, 0, 6, 0, 1, 0, 7]);

    let mut body = vec![0, 2, 0, 1];
    body.extend_from_slice(&u32::try_from(code.len()).expect("short").to_be_bytes());
    body.extend_from_slice(code);
    body.extend_from_slice(&[0, 0]); // no handlers
    match stack_map {
        Some(table) => {
            body.extend_from_slice(&[0, 1, 0, 8]);
            body.extend_from_slice(&u32::try_from(table.len()).expect("short").to_be_bytes());
            body.extend_from_slice(table);
        }
        None => body.extend_from_slice(&[0, 0]),
    }
    out.extend_from_slice(&u32::try_from(body.len()).expect("short").to_be_bytes());
    out.extend_from_slice(&body);
    out.extend_from_slice(&[0, 0]); // no class attributes
    out
}

fn body(class: &[u8]) -> Body {
    let parsed = cafebabe::parse_class(class).expect("a valid class");
    Body::of("T", &parsed.methods[0])
        .expect("comparable")
        .expect("has code")
}

/// `iload_0; ifeq L; iconst_1; ireturn; L: iconst_0; ireturn`, after `nops`.
fn branch(nops: usize, frame: &[u8]) -> Vec<u8> {
    let mut code = vec![0; nops];
    code.extend_from_slice(&[0x1a, 0x99, 0, 5, 0x04, 0xac, 0x03, 0xac]);
    class("(I)I", &code, Some(frame))
}

#[test]
fn nops_and_the_form_of_a_frame_do_not_count() {
    // same_frame at 6, against a full frame (locals: int, stack: none) at 8.
    let plain = body(&branch(0, &[0, 1, 6]));
    let padded = body(&branch(2, &[0, 1, 255, 0, 8, 0, 1, 1, 0, 0]));
    assert_eq!(plain, padded);
}

#[test]
fn ldc_and_ldc_w_are_the_same_instruction() {
    let narrow = body(&class("()Ljava/lang/Object;", &[0x12, 10, 0xb0], None));
    let wide = body(&class("()Ljava/lang/Object;", &[0x13, 0, 10, 0xb0], None));
    assert_eq!(narrow, wide);
}

#[test]
fn another_jump_target_or_frame_is_a_difference() {
    let plain = body(&branch(0, &[0, 1, 6]));
    // ifeq to the first ireturn instead.
    let mut code = vec![0x1a, 0x99, 0, 4, 0x04, 0xac, 0x03, 0xac];
    let elsewhere = body(&class("(I)I", &code, Some(&[0, 1, 5])));
    assert!(
        elsewhere
            .difference(&plain)
            .is_some_and(|text| text.starts_with("instruction 1"))
    );

    // The frame says the stack holds an int.
    code[3] = 5;
    let stack = body(&class("(I)I", &code, Some(&[0, 1, 64 + 6, 1])));
    assert!(
        stack
            .difference(&plain)
            .is_some_and(|text| text.starts_with("stack map frame 0"))
    );
}
