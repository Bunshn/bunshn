//! Bytes from a client that has not logged in yet must end in an error or a message, never in a
//! crash: a stack overflow aborts the whole server, and no `catch_unwind` stops it.

use bunshn_protocol::{ClientMsg, decode_payload};

/// Far less than a server thread has, so that recursion in the decoder shows.
const STACK: usize = 128 * 1024;

fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(STACK);
    thread.spawn(f).unwrap().join().unwrap();
}

/// The `Request` variant that used to hold a request: `files`, then the request itself.
const OLD_WITH_FILES: u8 = 101;

#[test]
fn a_deeply_nested_request_of_the_old_shape_is_an_error() {
    on_a_small_stack(|| {
        for levels in [100_000, 4_000, 600, 1] {
            // `ClientMsg::Request`, id 0, then each level with no files.
            let mut frame = vec![1, 0];
            for _ in 0..levels {
                frame.extend([OLD_WITH_FILES, 0]);
            }
            frame.push(0);
            assert!(decode_payload::<ClientMsg>(&frame).is_err(), "{levels}");
        }
    });
}

#[test]
fn random_bytes_never_crash_the_decoder() {
    on_a_small_stack(|| {
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..200_000_u32 {
            let len = next() as usize % if round % 100 == 0 { 8192 } else { 64 };
            let mut bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            // Half of them start as a request, so that they get into its variants.
            if round % 2 == 0 && len >= 3 {
                (bytes[0], bytes[1]) = (1, 0);
                bytes[2] %= 110;
            }
            // Some are valid messages by chance: what counts is that it returns.
            let _ = decode_payload::<ClientMsg>(&bytes);
        }
        // One variant over and over, which is how a nesting type would be found.
        for variant in 0..=110 {
            let mut bytes = vec![1, 0];
            bytes.resize(8192, variant);
            let _ = decode_payload::<ClientMsg>(&bytes);
        }
    });
}
