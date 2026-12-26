use swfdec_abc::Abc;

#[test]
fn uint_pool_uses_variable_length_encoding_and_preserves_following_fields() {
    let mut abc = Abc::default();
    abc.minor = 16;
    abc.major = 46;
    abc.pool.uints = vec![0, 127, 128, 16383, 16384, u32::MAX];
    abc.pool.doubles.push(2.5);
    abc.pool.strings.push("after uint".into());
    let bytes = abc.serialize();
    assert_eq!(
        &bytes[4..],
        &[
            1, 7, 0, 127, 128, 1, 255, 127, 128, 128, 1, 255, 255, 255, 255,
            15, // ints, uints
            2, 0, 0, 0, 0, 0, 0, 4, 64, // double pool
            2, 10, b'a', b'f', b't', b'e', b'r', b' ', b'u', b'i', b'n', b't', // strings
            1, 1, 1, 0, 0, 0, 0, 0,
        ]
    );
    let parsed = Abc::parse(&bytes).unwrap();
    assert_eq!(abc.pool.uints, parsed.pool.uints);
    assert_eq!(abc.pool.strings, parsed.pool.strings);
    assert_eq!(bytes, parsed.serialize());
}
