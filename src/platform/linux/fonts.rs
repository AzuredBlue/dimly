//! Text uses the font Dimly comes with. The list of the system's fonts takes some 2 MB, so it is only
//! there while a window needs it: Settings, and names in other scripts.
use slint::fontique_012::fontique::{Collection, CollectionOptions, SourceCache};
use slint::private_unstable_api::re_exports::SlintContext;
use std::cell::Cell;
use std::ffi::{CStr, c_char, c_int, c_long, c_uint, c_void};

thread_local! {
    static LOADED: Cell<bool> = const { Cell::new(false) };
}

fn without_system() -> Collection {
    Collection::new(CollectionOptions {
        shared: true,
        system_fonts: false,
    })
}

/// Before Slint starts, which would load the system's fonts.
pub fn init() {
    let _ = slint::fontique_012::set_shared_collection(without_system());
}

/// Loads the system's fonts, until `unload`.
pub fn load() {
    if let Some(slint) = SlintContext::current().filter(|_| !LOADED.replace(true)) {
        let mut fonts = slint.font_context().borrow_mut();
        fonts.collection.load_system_fonts();
        fonts.clear_registered_static_fonts();
    }
}

/// Loads the system's fonts if Dimly's own lacks a character of `text`.
pub fn load_for(text: &str) {
    if !text.chars().all(has) {
        load();
    }
}

/// While there are no windows.
pub fn unload() {
    if let Some(slint) = SlintContext::current().filter(|_| LOADED.take()) {
        let mut fonts = slint.font_context().borrow_mut();
        fonts.collection = without_system();
        fonts.source_cache = SourceCache::new_shared();
        // Each new window registers Dimly's font again.
        fonts.clear_registered_static_fonts();
    }
}

/// Whether ui/fonts/GoogleSansFlex.ttf has a letter, digit or mark.
fn has(c: char) -> bool {
    const MISSING: &str = "ĈĉĔĕĜĝĤĥĬĭĴĵĸŉŊŋŎŏŜŝŦŧ";
    matches!(c, ' '..='~' | '\u{a0}'..='ž' | '–' | '—' | '…' | '−') && !MISSING.contains(c)
}

/// Skia would load a second list of the system's fonts, although Slint only gives it fonts to draw
/// with. This takes the place of Fontconfig's function in the program: a configuration without fonts.
#[unsafe(no_mangle)]
extern "C" fn FcInitLoadConfigAndFonts() -> *mut c_void {
    #[link(name = "fontconfig")]
    unsafe extern "C" {
        fn FcConfigCreate() -> *mut c_void;
    }
    // SAFETY: it has no conditions.
    unsafe { FcConfigCreate() }
}

/// Dimly's font has no hinting of its own, so FreeType would fit its letters to the pixel grid both ways.
/// That spaces them unevenly, as Slint places them by their real widths. This takes the place of
/// FreeType's function in the program and fits text vertically only, like Plasma does by default.
#[unsafe(no_mangle)]
unsafe extern "C" fn FT_Load_Glyph(face: *const Face, glyph: c_uint, flags: c_int) -> c_int {
    const FT_LOAD_TARGET_LIGHT: c_int = 1 << 16;
    // SAFETY: Skia passes a valid face, and the next function of this name is FreeType's own.
    unsafe {
        let family = (*face).family;
        // Icons lose their even line widths that way.
        let icons = !family.is_null() && CStr::from_ptr(family) == c"Dimly Icons";
        let flags = flags | if icons { 0 } else { FT_LOAD_TARGET_LIGHT };
        let next = libc::dlsym(libc::RTLD_NEXT, c"FT_Load_Glyph".as_ptr());
        let load: unsafe extern "C" fn(*const Face, c_uint, c_int) -> c_int =
            std::mem::transmute(next);
        load(face, glyph, flags)
    }
}

/// The start of FreeType's FT_FaceRec.
#[repr(C)]
struct Face {
    numbers: [c_long; 5],
    family: *const c_char,
}
