//! Limitless as a WebAssembly module.
//!
//! JavaScript sees a handful of C functions that take and return numbers.
//! Whatever is longer than a number travels as UTF-8 text through the memory of
//! the module, and the texts are those of the text protocol (see
//! `limitless::protocol`), so there is nothing new to learn. `web/limitless.js`
//! wraps all of this in a class.
//!
//! # Conventions
//!
//! *Text going in.* The caller reserves a buffer with [`limitless_alloc`], writes
//! the text into it, passes address and length in bytes, and releases the buffer
//! with [`limitless_free`]. No function keeps a pointer to it.
//!
//! *Text coming out.* Every engine owns one text, the answer to the last call.
//! [`limitless_text`] and [`limitless_text_length`] tell where it is. It must be
//! copied before the next call with the same engine, which replaces it.
//!
//! *Errors.* Functions that can fail return 0 for success and 1 for failure. In
//! the second case the text says what was wrong, and the engine remains usable.
//!
//! *Panics.* A panic is a bug in the engine and ends in a trap, which JavaScript
//! sees as a `WebAssembly.RuntimeError` without any explanation. The message is
//! therefore handed to the imported function `limitless.panicked` first. The
//! state of the instance is undefined from then on. Whoever wants to go on needs
//! a new instance; the compiled module can be reused.
//!
//! # Imports
//!
//! | Name                                  | Meaning                            |
//! |---------------------------------------|------------------------------------|
//! | `limitless.now() -> f64`              | Milliseconds since some fixed time |
//! | `limitless.panicked(address, length)` | Takes the message of a panic       |
//!
//! The functions exist in native builds as well, which is how they are tested.
//! Pointers and lengths are 32 bits wide in WebAssembly.

mod session;

use session::Session;
use std::alloc::Layout;

/// An engine as JavaScript knows it: a pointer to pass around.
pub struct Handle {
    session: Session,
    /// Answer to the last call.
    text: String,
}

/// Reserves a buffer of `length` bytes for passing text to the engine. The
/// caller owns it until handing it back to [`limitless_free`]. Returns null if
/// there is not enough memory.
#[unsafe(no_mangle)]
pub extern "C" fn limitless_alloc(length: usize) -> *mut u8 {
    match buffer(length) {
        // SAFETY: the layout is not empty.
        Some(layout) => unsafe { std::alloc::alloc(layout) },
        None => std::ptr::null_mut(),
    }
}

/// Releases a buffer.
///
/// # Safety
/// `address` must come from [`limitless_alloc`], called with the same length, and
/// must not have been released before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_free(address: *mut u8, length: usize) {
    let layout = buffer(length).expect("no buffer can be that large");
    // SAFETY: by contract this is how the buffer was allocated.
    unsafe { std::alloc::dealloc(address, layout) }
}

/// Memory layout of a buffer, which is never empty even if its text is.
fn buffer(length: usize) -> Option<Layout> {
    Layout::array::<u8>(length.max(1)).ok()
}

/// Creates an engine with a hash table of `hash_mb` MiB (1 to 1024; other values
/// are adjusted). `seed` decides how the lower strength levels draw lots. The
/// caller owns the engine until passing it to [`limitless_delete`]. Returns null
/// if there is not enough memory.
#[unsafe(no_mangle)]
pub extern "C" fn limitless_new(hash_mb: u32, seed: u32) -> *mut Handle {
    report_panics();
    match Session::new(hash_mb as usize, seed as u64) {
        Some(session) => Box::into_raw(Box::new(Handle {
            session,
            text: String::new(),
        })),
        None => std::ptr::null_mut(),
    }
}

/// Destroys an engine and releases its memory.
///
/// # Safety
/// `engine` must come from [`limitless_new`] and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_delete(engine: *mut Handle) {
    // SAFETY: by contract the pointer comes from `Box::into_raw` and nobody else
    // uses it.
    drop(unsafe { Box::from_raw(engine) });
}

/// Makes the engine forget what it has learned so far. To be called between
/// games, not between the moves of one game. The position stays.
///
/// # Safety
/// `engine` must come from [`limitless_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_new_game(engine: *mut Handle) {
    // SAFETY: by contract the engine exists and nobody else uses it.
    let engine = unsafe { &mut *engine };
    engine.session.new_game();
    engine.text.clear();
}

/// Sets the position from ICN: a starting position followed by any number of
/// moves, all of which are verified. Returns 0 if the text made sense; the
/// answer is then empty or, if the game is over, its result and the reason, such
/// as `1-0 Checkmate`. Returns 1 after an error and leaves the position alone.
///
/// # Safety
/// `engine` must come from [`limitless_new`], and `address` must point to
/// `length` bytes that have been written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_position(
    engine: *mut Handle,
    address: *const u8,
    length: usize,
) -> u32 {
    // SAFETY: the contract is the same.
    unsafe { answer(engine, address, length, Session::position) }
}

/// Lists the legal moves that the engine takes into consideration, separated by
/// spaces. On an unbounded board that can only be a selection.
///
/// # Safety
/// `engine` must come from [`limitless_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_moves(engine: *mut Handle) {
    // SAFETY: by contract the engine exists and nobody else uses it.
    let engine = unsafe { &mut *engine };
    engine.text = engine.session.moves();
}

/// Searches the current position. The text gives the limits in the words of the
/// `go` command, at least one of
///
/// ```text
/// movetime <ms>
/// wtime <ms> btime <ms> winc <ms> binc <ms>
/// depth <plies>
/// nodes <count>
/// ```
///
/// and may end with `level <n>` for the strength: 3 is full strength and the
/// default, 2 and 1 are weaker. Times are used up completely, so the caller has
/// to subtract what it needs for itself. Returns 0 and two lines of text,
///
/// ```text
/// info depth 9 seldepth 17 score cp 21 nodes 61203 nps 204010 hashfull 12 time 300 pv 5,2>5,4 5,7>5,5
/// bestmove 5,2>5,4
/// ```
///
/// where the move is `(none)` if there is no legal one; or 1 after an error.
/// Nothing can interrupt a search, and a depth alone does not promise an end:
/// where many pieces attack each other, depth 1 can take minutes.
///
/// # Safety
/// As for [`limitless_position`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_search(
    engine: *mut Handle,
    address: *const u8,
    length: usize,
) -> u32 {
    // SAFETY: the contract is the same.
    unsafe { answer(engine, address, length, Session::search) }
}

/// Runs the benchmark of the engine to a certain depth, 1 to 30, and answers with
/// nodes per variant, total and speed. The node counts must be those of the
/// native program: `limitless bench <depth>`.
///
/// # Safety
/// `engine` must come from [`limitless_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_bench(engine: *mut Handle, depth: i32) {
    // SAFETY: by contract the engine exists and nobody else uses it.
    let engine = unsafe { &mut *engine };
    engine.text = session::benchmark(depth);
}

/// Address of the answer to the last call. It belongs to the engine and is valid
/// until the next call with the same engine.
///
/// # Safety
/// `engine` must come from [`limitless_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_text(engine: *const Handle) -> *const u8 {
    // SAFETY: by contract the engine exists and nobody else uses it.
    unsafe { &*engine }.text.as_ptr()
}

/// Length in bytes of the answer to the last call.
///
/// # Safety
/// `engine` must come from [`limitless_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn limitless_text_length(engine: *const Handle) -> usize {
    // SAFETY: by contract the engine exists and nobody else uses it.
    unsafe { &*engine }.text.len()
}

/// Calls a function with the caller's text and keeps what it answers.
///
/// # Safety
/// As for [`limitless_position`].
unsafe fn answer(
    engine: *mut Handle,
    address: *const u8,
    length: usize,
    function: impl FnOnce(&mut Session, &str) -> Result<String, String>,
) -> u32 {
    // SAFETY: by contract the engine exists and nobody else uses it.
    let engine = unsafe { &mut *engine };
    // SAFETY: by contract the bytes exist, and nobody can change them while this
    // function runs.
    let bytes = unsafe { std::slice::from_raw_parts(address, length) };
    let result = match std::str::from_utf8(bytes) {
        Ok(text) => function(&mut engine.session, text),
        Err(e) => Err(format!("the text is not valid UTF-8: {e}")),
    };
    let failed = result.is_err();
    engine.text = result.unwrap_or_else(|message| message);
    failed as u32
}

/// Lets JavaScript know why a trap is about to happen.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
fn report_panics() {
    #[link(wasm_import_module = "limitless")]
    unsafe extern "C" {
        fn panicked(address: *const u8, length: usize);
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|info| {
            let message = info.to_string();
            // SAFETY: the message outlives the call, which only reads it.
            unsafe { panicked(message.as_ptr(), message.len()) }
        }));
    });
}

/// Native programs print the message by themselves.
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
fn report_panics() {}

#[cfg(test)]
mod tests {
    use super::*;

    type Function = unsafe extern "C" fn(*mut Handle, *const u8, usize) -> u32;

    /// Does what JavaScript has to do to pass a text and to get the answer.
    fn ask(engine: *mut Handle, function: Function, text: &[u8]) -> (u32, String) {
        let address = limitless_alloc(text.len());
        assert!(!address.is_null());
        // SAFETY: the buffer has room for the text, which is written before
        // anybody reads it, and the callers pass engines that exist.
        unsafe {
            std::ptr::copy_nonoverlapping(text.as_ptr(), address, text.len());
            let status = function(engine, address, text.len());
            limitless_free(address, text.len());
            (status, answer_of(engine))
        }
    }

    /// # Safety
    /// The engine must exist.
    unsafe fn answer_of(engine: *mut Handle) -> String {
        // SAFETY: the text exists as long as nobody calls the engine.
        let bytes = unsafe {
            std::slice::from_raw_parts(limitless_text(engine), limitless_text_length(engine))
        };
        String::from_utf8(bytes.to_vec()).expect("answers are UTF-8")
    }

    #[test]
    fn a_conversation_through_the_c_functions() {
        let engine = limitless_new(1, 1);
        assert!(!engine.is_null());

        let start = "w 1,8,1,8 K5,6|R1,1|k5,8";
        let position = ask(engine, limitless_position, start.as_bytes());
        assert_eq!(position, (0, String::new()));
        let (status, answer) = ask(engine, limitless_search, b"depth 3");
        assert_eq!(status, 0);
        assert!(answer.starts_with("info depth "), "{answer}");
        assert!(answer.ends_with("\nbestmove 1,1>1,8"), "{answer}");

        // Errors do not change the position.
        for text in [&b""[..], b"nonsense", b"\xff\xfe"] {
            let (status, message) = ask(engine, limitless_position, text);
            assert_eq!(status, 1);
            assert!(!message.is_empty());
        }
        assert_eq!(ask(engine, limitless_search, b"").0, 1);
        // SAFETY: the engine exists until the last of these calls.
        unsafe {
            limitless_moves(engine);
            assert!(answer_of(engine).split(' ').any(|m| m == "1,1>1,8"));
            limitless_new_game(engine);
            assert_eq!(answer_of(engine), "");
            let mate = format!("{start} 1,1>1,8");
            let ending = ask(engine, limitless_position, mate.as_bytes());
            assert_eq!(ending, (0, "1-0 Checkmate".into()));
            limitless_moves(engine);
            assert_eq!(answer_of(engine), "");
            limitless_bench(engine, 1);
            assert!(answer_of(engine).contains(" nodes "));
            limitless_delete(engine);
        }
    }

    #[test]
    fn impossible_buffers_are_refused() {
        assert!(limitless_alloc(usize::MAX).is_null());
        let empty = limitless_alloc(0);
        assert!(!empty.is_null());
        // SAFETY: it has just been allocated.
        unsafe { limitless_free(empty, 0) };
    }
}
