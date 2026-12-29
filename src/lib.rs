//! Faithful port of GNU coreutils 9.4 tail(1): tail.c — last-part
//! file printer with -f follow (inotify + polling), -c/-n units,
//! headers, obsolete-option parsing, and gnulib xstrtol/quotearg.
#![allow(unsafe_code)]
// SAFETY: unsafe is confined to libc FFI (inotify/poll/fstatfs/stdio/
// locale/errno), matching the established SigmaOS port pattern.

use std::sync::OnceLock;

pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: one-time locale probe at first use.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            let cs = libc::nl_langinfo(libc::CODESET);
            if cs.is_null() {
                return false;
            }
            let v = std::ffi::CStr::from_ptr(cs).to_string_lossy();
            let u = v.to_ascii_uppercase();
            u.contains("UTF-8") || u.contains("UTF8")
        }
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}
// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
    /// clocale_quoting_style.
    Clocale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale/clocale_quoting_style
/// (gettext_quote fallback).
fn locale_quotes(style: QStyle) -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else if style == QStyle::Clocale {
        (b"`", b"'")
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

extern "C" {
    /// POSIX iswprint(3); wint_t is u32 on Linux.
    fn iswprint(wc: u32) -> i32;
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    // SAFETY: iswprint is always safe to call; the locale was set by
    // is_utf8_locale() before any multibyte scan.
    unsafe { iswprint(ch as u32) != 0 }
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale || style == QStyle::Clocale {
        locale_quotes(style)
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale | QStyle::Clocale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale | QStyle::Clocale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
/// Mirrors gnulib `emit_ancillary_info`: returns true when the
/// effective LC_MESSAGES locale name starts with "en_" (English
/// locales suppress the --help translation-bugs line). Applies
/// `setlocale(LC_ALL, "")` first, like `initialize_main`.
pub fn lc_messages_is_en() -> bool {
    // SAFETY: setlocale with valid category and ""/NULL pointers is
    // always safe; the returned pointer is a static C string.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        let p = libc::setlocale(libc::LC_MESSAGES, std::ptr::null());
        if p.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(p).to_bytes().starts_with(b"en_")
    }
}

use std::ffi::CStr;
#[cfg(unix)]
#[allow(dead_code)]
fn errno() -> i32 {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe { *libc::__errno_location() }
}

/// strerror(3) text for `errno`, matching error(3) output.
pub fn errno_str(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static C string.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}
fn stderr_write(b: &[u8]) {
    flush_stdout();
    // SAFETY: write stderr.
    unsafe {
        libc::write(libc::STDERR_FILENO, b.as_ptr() as *const _, b.len());
    }
}

thread_local! {
    static OUT_BUF: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn out_write_all(b: &[u8]) {
    // SAFETY: write stdout.
    unsafe {
        let mut off = 0usize;
        while off < b.len() {
            let n = libc::write(
                libc::STDOUT_FILENO,
                b[off..].as_ptr() as *const _,
                b.len() - off,
            );
            if n <= 0 {
                break;
            }
            off += n as usize;
        }
    }
}

fn flush_stdout() {
    let head: Vec<u8> = OUT_BUF.with(|o| std::mem::take(&mut *o.borrow_mut()));
    if !head.is_empty() {
        out_write_all(&head);
    }
}

/// exit(3) equivalent: flush stdio stdout first (atexit close_stdout).
fn xexit(code: i32) -> ! {
    flush_stdout();
    std::process::exit(code);
}

const GETOPT_HELP_CHAR: i32 = -2;
const GETOPT_VERSION_CHAR: i32 = -3;

struct LongOpt {
    name: &'static [u8],
    has_arg: u8, // 0 none, 1 required
    val: i32,
}

/// One getopt result for kill's dispatch.
struct GOut {
    c: i32,
    /// attached/next-element argument bytes (required-arg opts, and
    /// optional-arg letters when rest-of-element exists)
    optarg: Option<Vec<u8>>,
    /// getopt_long option index for long opts (-1 for short opts)
    #[allow(dead_code)]
    oi: i32,
}

enum GStep {
    Opt(GOut),
    Done,
}

/// Faithful port of glibc getopt state. `perm[k]` is the args index
/// sitting at argv position k+1 (argv[0]=prog is implicit).
struct GOpt {
    perm: Vec<usize>,
    argc: usize, // args.len() + 1
    optind: usize,
    first_nonopt: usize,
    last_nonopt: usize,
    /// (perm index, byte pos) of next unconsumed option char
    nextchar: Option<(usize, usize)>,
    /// 0=PERMUTE, 1=REQUIRE_ORDER, 2=RETURN_IN_ORDER (gnulib ordering)
    ordering: u8,
    longopts: &'static [LongOpt],
    optstring: &'static [u8],
}

impl GOpt {
    fn new(
        args: &[Vec<u8>],
        posix: bool,
        longopts: &'static [LongOpt],
        optstring: &'static [u8],
    ) -> Self {
        // gnulib getopt_init: optstring[0] '-'/'+' overrides POSIXLY_CORRECT.
        let ordering = match optstring.first() {
            Some(b'-') => 2,
            Some(b'+') => 1,
            _ if posix => 1,
            _ => 0,
        };
        GOpt {
            perm: (0..args.len()).collect(),
            argc: args.len() + 1,
            optind: 1,
            first_nonopt: 1,
            last_nonopt: 1,
            nextchar: None,
            ordering,
            longopts,
            optstring,
        }
    }

    /// glibc optstring class for short option `c`:
    /// 0=invalid, 1=optional arg (::), 2=no arg, 3=required arg (:)
    fn optclass(&self, c: u8) -> u8 {
        let s = self.optstring;
        let mut i = 0;
        // skip leading '+'/'-' ordering chars
        while i < s.len() && (s[i] == b'+' || s[i] == b'-') {
            i += 1;
        }
        while i < s.len() {
            if s[i] == c {
                if i + 1 < s.len() && s[i + 1] == b':' {
                    if i + 2 < s.len() && s[i + 2] == b':' {
                        return 1;
                    }
                    return 3;
                }
                return 2;
            }
            i += 1;
        }
        0
    }

    fn elem<'a>(&self, args: &'a [Vec<u8>], argv_idx: usize) -> &'a [u8] {
        &args[self.perm[argv_idx - 1]]
    }

    /// NONOPTION_P: doesn't start with '-' or is exactly "-".
    fn nonoption_p(&self, args: &[Vec<u8>], argv_idx: usize) -> bool {
        let e = self.elem(args, argv_idx);
        e.first() != Some(&b'-') || e.len() == 1
    }

    /// exchange(): swap nonopt block [first_nonopt,last_nonopt) with
    /// processed-option block [last_nonopt,optind), all argv indices.
    fn exchange(&mut self) {
        let (mut bottom, middle, mut top) =
            (self.first_nonopt - 1, self.last_nonopt - 1, self.optind - 1);
        while top > middle && middle > bottom {
            if top - middle > middle - bottom {
                let len = middle - bottom;
                for i in 0..len {
                    self.perm.swap(bottom + i, top - (middle - bottom) + i);
                }
                top -= len;
            } else {
                let len = top - middle;
                for i in 0..len {
                    self.perm.swap(bottom + i, middle + i);
                }
                bottom += len;
            }
        }
        self.first_nonopt += self.optind - self.last_nonopt;
        self.last_nonopt = self.optind;
    }

    /// The advance-to-next-element block of _getopt_internal_r.
    /// Returns: Some(step) when an option result/error/done is ready,
    /// None when nextchar was set for short-option processing.
    fn advance(&mut self, args: &[Vec<u8>], argv0: &[u8]) -> Result<Option<GStep>, ()> {
        if self.last_nonopt > self.optind {
            self.last_nonopt = self.optind;
        }
        if self.first_nonopt > self.optind {
            self.first_nonopt = self.optind;
        }

        if self.ordering == 0 {
            // PERMUTE
            if self.first_nonopt != self.last_nonopt && self.last_nonopt != self.optind {
                self.exchange();
            } else if self.last_nonopt != self.optind {
                self.first_nonopt = self.optind;
            }
            while self.optind < self.argc && self.nonoption_p(args, self.optind) {
                self.optind += 1;
            }
            self.last_nonopt = self.optind;
        }

        // "--" ends options: skip it, exchange with previous
        // non-options as if it were an option, skip the rest (all
        // orderings — glibc does this unconditionally).
        if self.optind != self.argc && self.elem(args, self.optind) == b"--" {
            self.optind += 1;
            if self.first_nonopt != self.last_nonopt && self.last_nonopt != self.optind {
                self.exchange();
            } else if self.first_nonopt == self.last_nonopt {
                self.first_nonopt = self.optind;
            }
            self.last_nonopt = self.argc;
            self.optind = self.argc;
        }

        if self.optind == self.argc {
            if self.first_nonopt != self.last_nonopt {
                self.optind = self.first_nonopt;
            }
            return Ok(Some(GStep::Done));
        }

        if self.nonoption_p(args, self.optind) {
            match self.ordering {
                1 => return Ok(Some(GStep::Done)),
                2 => {
                    // RETURN_IN_ORDER: pass the non-option through as
                    // option char 1 with optarg = the element itself.
                    let e = self.elem(args, self.optind).to_vec();
                    self.optind += 1;
                    return Ok(Some(GStep::Opt(GOut {
                        c: 1,
                        optarg: Some(e),
                        oi: -1,
                    })));
                }
                _ => return Err(()),
            }
        }

        // option element found
        let e = self.elem(args, self.optind);
        if e.len() > 1 && e[1] == b'-' {
            // "--foo" is always a long option ("--" handled above)
            self.nextchar = Some((self.optind - 1, 2));
            return self.process_long(args, argv0).map(Some);
        }
        // short option cluster
        self.nextchar = Some((self.optind - 1, 1));
        Ok(None)
    }

    /// process_long_option: nextchar points at name start (after "--").
    fn process_long(&mut self, args: &[Vec<u8>], argv0: &[u8]) -> Result<GStep, ()> {
        let (pidx, cpos) = self.nextchar.take().unwrap();
        let aidx = self.perm[pidx];
        let elem = args[aidx].clone();
        // nameend: scan from cpos until '=' or end
        let mut nameend = cpos;
        while nameend < elem.len() && elem[nameend] != b'=' {
            nameend += 1;
        }
        let name = &elem[cpos..nameend];
        let namelen = name.len();
        let rest = &elem[cpos..]; // nextchar to NUL for messages

        // exact match
        let mut pfound: Option<&LongOpt> = None;
        for p in self.longopts {
            if p.name.len() == namelen && p.name[..namelen] == *name {
                pfound = Some(p);
                break;
            }
        }

        if pfound.is_none() {
            // abbreviations: first nonexact match + differing later ones
            let mut ambig_set = 0u32;
            let mut any_diff = false;
            let mut f: Option<&LongOpt> = None;
            for (idx, p) in self.longopts.iter().enumerate() {
                if p.name.len() >= namelen && p.name[..namelen] == *name {
                    match f {
                        None => {
                            f = Some(p);
                            ambig_set |= 1 << idx;
                        }
                        Some(first) if p.has_arg != first.has_arg || p.val != first.val => {
                            ambig_set |= 1 << idx;
                            any_diff = true;
                        }
                        _ => {}
                    }
                }
            }
            if any_diff {
                let mut msg = argv0.to_vec();
                msg.extend_from_slice(b": option '--");
                msg.extend_from_slice(rest);
                msg.extend_from_slice(b"' is ambiguous; possibilities:");
                for (idx, p) in self.longopts.iter().enumerate() {
                    if ambig_set & (1 << idx) != 0 {
                        msg.extend_from_slice(b" '--");
                        msg.extend_from_slice(p.name);
                        msg.push(b'\'');
                    }
                }
                msg.push(b'\n');
                stderr_write(&msg);
                self.optind += 1;
                return Ok(GStep::Opt(GOut {
                    c: b'?' as i32,
                    optarg: None,
                    oi: -1,
                }));
            }
            pfound = f;
        }

        let p = match pfound {
            Some(p) => p,
            None => {
                let mut msg = argv0.to_vec();
                msg.extend_from_slice(b": unrecognized option '--");
                msg.extend_from_slice(rest);
                msg.push(b'\'');
                msg.push(b'\n');
                stderr_write(&msg);
                self.optind += 1;
                return Ok(GStep::Opt(GOut {
                    c: b'?' as i32,
                    optarg: None,
                    oi: -1,
                }));
            }
        };

        // matched: consume element
        self.optind += 1;

        let optarg: Option<Vec<u8>>;
        if nameend < elem.len() {
            // '=' present
            if p.has_arg == 1 || p.has_arg == 2 {
                optarg = Some(elem[nameend + 1..].to_vec());
            } else {
                let mut m = argv0.to_vec();
                m.extend_from_slice(b": option '--");
                m.extend_from_slice(p.name);
                m.extend_from_slice(b"' doesn't allow an argument\n");
                stderr_write(&m);
                return Ok(GStep::Opt(GOut {
                    c: b'?' as i32,
                    optarg: None,
                    oi: -1,
                }));
            }
        } else if p.has_arg == 2 {
            // optional_argument: no '=' → no optarg, don't consume next
            optarg = None;
        } else if p.has_arg == 1 {
            if self.optind < self.argc {
                let naidx = self.perm[self.optind - 1];
                optarg = Some(args[naidx].clone());
                self.optind += 1;
            } else {
                let mut m = argv0.to_vec();
                m.extend_from_slice(b": option '--");
                m.extend_from_slice(p.name);
                m.extend_from_slice(b"' requires an argument\n");
                stderr_write(&m);
                return Ok(GStep::Opt(GOut {
                    c: b'?' as i32,
                    optarg: None,
                    oi: -1,
                }));
            }
        } else {
            optarg = None;
        }

        let oi = self
            .longopts
            .iter()
            .position(|q| std::ptr::eq(q, p))
            .map(|i| i as i32)
            .unwrap_or(-1);
        Ok(GStep::Opt(GOut {
            c: p.val,
            optarg,
            oi,
        }))
    }

    /// One _getopt_internal_r step for short options.
    /// nextchar must be set (by advance).
    fn next_short(&mut self, args: &[Vec<u8>], argv0: &[u8]) -> Result<GStep, ()> {
        let (pidx, mut cpos) = self.nextchar.take().unwrap();
        let aidx = self.perm[pidx];
        let elem = args[aidx].clone();
        let c = elem[cpos];
        cpos += 1;
        self.nextchar = if cpos < elem.len() {
            Some((pidx, cpos))
        } else {
            None
        };
        // "Increment optind when we start to process its last character."
        if cpos >= elem.len() {
            self.optind += 1;
        }

        let cls = self.optclass(c);
        if cls == 0 {
            let mut msg = argv0.to_vec();
            msg.extend_from_slice(b": invalid option -- '");
            msg.push(c);
            msg.push(b'\'');
            msg.push(b'\n');
            stderr_write(&msg);
            return Ok(GStep::Opt(GOut {
                c: b'?' as i32,
                optarg: None,
                oi: -1,
            }));
        }

        match cls {
            1 => {
                // optional arg (::)
                let optarg = if cpos < elem.len() {
                    // rest of element is the arg; element consumed
                    self.optind += 1;
                    self.nextchar = None;
                    Some(elem[cpos..].to_vec())
                } else {
                    None
                };
                Ok(GStep::Opt(GOut {
                    c: c as i32,
                    optarg,
                    oi: -1,
                }))
            }
            2 => Ok(GStep::Opt(GOut {
                c: c as i32,
                optarg: None,
                oi: -1,
            })),
            _ => {
                // required arg (:)
                let optarg = if cpos < elem.len() {
                    self.optind += 1;
                    self.nextchar = None;
                    elem[cpos..].to_vec()
                } else if self.optind < self.argc {
                    let naidx = self.perm[self.optind - 1];
                    let v = args[naidx].clone();
                    self.optind += 1;
                    v
                } else {
                    let mut msg = argv0.to_vec();
                    msg.extend_from_slice(b": option requires an argument -- '");
                    msg.push(c);
                    msg.push(b'\'');
                    msg.push(b'\n');
                    stderr_write(&msg);
                    return Ok(GStep::Opt(GOut {
                        c: b'?' as i32,
                        optarg: None,
                        oi: -1,
                    }));
                };
                Ok(GStep::Opt(GOut {
                    c: c as i32,
                    optarg: Some(optarg),
                    oi: -1,
                }))
            }
        }
    }

    /// Remaining operands: argv[optind..argc] in permuted order
    /// (optind was reset to first_nonopt by the Done path when
    /// permutation moved non-options to the front).
    fn operands<'a>(&self, args: &'a [Vec<u8>]) -> Vec<&'a [u8]> {
        (self.optind..self.argc)
            .map(|i| self.elem(args, i))
            .collect()
    }

    /// One full getopt step.
    fn step(&mut self, args: &[Vec<u8>], argv0: &[u8]) -> Result<GStep, ()> {
        if self.nextchar.is_none() {
            if let Some(s) = self.advance(args, argv0)? {
                return Ok(s);
            }
            // nextchar now set → fall through to next_short
        }
        self.next_short(args, argv0)
    }
}
const LOK: u8 = 0;
const LOVER: u8 = 1; // LONGINT_OVERFLOW
const LSFX: u8 = 2; // LONGINT_INVALID_SUFFIX_CHAR
const LINV: u8 = 4; // LONGINT_INVALID

// gnulib xstrtol base-10 (signed), valid_suffixes semantics:
// '0' entry enables iB/kB-style second suffixes for power letters.
// Returns (value clamped to i64, err bits).
// Suffix processing for tail s[pos..] with parsed value tmp.
// bkm_scale: multiply with i64-range overflow → saturate + flag.

// ==================================================================
// xstrtol unsigned/signed variants returning endptr (for humblock and
// du's -d/-t/-B argument parsing).
// ==================================================================

/// strtoumax base-10 prefix: returns (value, digits_end_pos).
fn strtoumax_prefix(s: &[u8]) -> (u128, usize, u8) {
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        i += 1;
    }
    let mut v: u128 = 0;
    let mut of = false;
    while i < s.len() && s[i].is_ascii_digit() {
        v = v.saturating_mul(10).saturating_add((s[i] - b'0') as u128);
        if v > u64::MAX as u128 {
            of = true;
        }
        i += 1;
    }
    (v, i, if of { LOVER } else { LOK })
}

/// xstrtoumax: (value, err, endpos). valid_suffixes "...0" enables
/// iB/kB/D second-suffix forms.
fn xstrtoumax_ptr(s: &[u8], valid: &[u8]) -> (u64, u8, usize) {
    // __xstrtol unsigned path: '-' after whitespace → LONGINT_INVALID
    // with endptr = nptr (start).
    {
        let mut i = 0;
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < s.len() && s[i] == b'-' {
            return (0, LINV, 0);
        }
    }
    let (mut v, pos, mut err) = strtoumax_prefix(s);
    if pos == 0 || (pos == s.len() && s[pos - 1].is_ascii_whitespace()) {
        // no conversion
    }
    // ndig==0 case: check first char (of s incl. ws/sign skip? C uses
    // *p==s → endptr at start; but suffix check uses s[0]? gnulib:
    // if (*p == s) { if valid_suffix contains *s → tmp=1, p=s } — uses
    // first char of ORIGINAL s.
    let first = s.first().copied().unwrap_or(0);
    let had_digits = {
        // recompute: digits were consumed iff pos>0 and the char before
        // pos region contained a digit — simpler: rescan
        let mut i = 0;
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
            i += 1;
        }
        i < s.len() && s[i].is_ascii_digit()
    };
    if !had_digits {
        if first != 0 && valid.contains(&first) {
            // number = 1, suffix at pos 0
            return xstrtoumax_suffix(valid, s, 0, 1, LOK);
        }
        return (0, LINV, 0);
    }
    if v > u64::MAX as u128 {
        err |= LOVER;
        v = u64::MAX as u128;
    }
    xstrtoumax_suffix(valid, s, pos, v as u64, err)
}

fn xstrtoumax_suffix(
    valid: &[u8],
    s: &[u8],
    pos: usize,
    mut tmp: u64,
    mut err: u8,
) -> (u64, u8, usize) {
    if pos >= s.len() {
        return (tmp, err, pos);
    }
    let c = s[pos];
    if !valid.contains(&c) {
        return (tmp, err | LSFX, pos);
    }
    let mut base: u128 = 1024;
    let mut suffixes = 1usize;
    let powish = matches!(
        c,
        b'E' | b'G'
            | b'g'
            | b'k'
            | b'K'
            | b'M'
            | b'm'
            | b'P'
            | b'Q'
            | b'R'
            | b'T'
            | b't'
            | b'Y'
            | b'Z'
    );
    if powish && valid.contains(&b'0') && pos + 1 < s.len() {
        match s[pos + 1] {
            b'i' => {
                if pos + 2 < s.len() && s[pos + 2] == b'B' {
                    suffixes += 2;
                }
            }
            b'B' | b'D' => {
                base = 1000;
                suffixes += 1;
            }
            _ => {}
        }
    }
    let (mul, is_pow, pexp) = match c {
        b'b' => (512u128, false, 0u32),
        b'B' => (1024, false, 0),
        b'c' => (1, false, 0),
        b'w' => (2, false, 0),
        b'E' => (0, true, 6),
        b'G' | b'g' => (0, true, 3),
        b'k' | b'K' => (0, true, 1),
        b'M' | b'm' => (0, true, 2),
        b'P' => (0, true, 5),
        b'Q' => (0, true, 10),
        b'R' => (0, true, 9),
        b'T' | b't' => (0, true, 4),
        b'Y' => (0, true, 8),
        b'Z' => (0, true, 7),
        _ => return (tmp, err | LSFX, pos),
    };
    let mut m: u128 = if is_pow {
        let mut r: u128 = 1;
        for _ in 0..pexp {
            r = r.saturating_mul(base);
        }
        r
    } else {
        mul
    };
    let _ = &mut m;
    // overflow-checked multiply like bkm_scale (unsigned → u64 max)
    let prod = (tmp as u128).saturating_mul(if is_pow {
        let mut r: u128 = 1;
        for _ in 0..pexp {
            r = r.saturating_mul(base);
        }
        r
    } else {
        mul
    });
    if prod > u64::MAX as u128 {
        err |= LOVER;
        tmp = u64::MAX;
    } else {
        tmp = prod as u64;
    }
    let next = pos + suffixes;
    if next < s.len() {
        err |= LSFX;
    }
    (tmp, err, next)
}

// ==================================================================
// tail engine — faithful port of tail.c (non-follow + follow)
// ==================================================================

fn pouts(s: &[u8]) {
    OUT_BUF.with(|o| {
        let mut b = o.borrow_mut();
        b.extend_from_slice(s);
        if b.len() > (1 << 20) {
            let head: Vec<u8> = std::mem::take(&mut *b);
            drop(b);
            out_write_all(&head);
        }
    });
}

/// error(3): "prog: msg[: strerror]\n" on stderr; exits when status != 0.
fn error_msg(prog: &[u8], status: i32, err: i32, body: &[u8]) {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(body);
    if err != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(err));
    }
    m.push(b'\n');
    stderr_write(&m);
    if status != 0 {
        xexit(status);
    }
}

fn usage_fail(prog: &[u8]) -> ! {
    let mut m = b"Try '".to_vec();
    m.extend_from_slice(prog);
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
    xexit(1);
}

// ---- small libc-ish helpers --------------------------------------

const BUFSIZ_: usize = 8192;
const COPY_TO_EOF: u64 = u64::MAX;
const COPY_A_BUFFER: u64 = u64::MAX - 1;
const DEFAULT_N_LINES: u64 = 10;
const DEFAULT_MAX_N_UNCHANGED_STATS: u64 = 5;
const OFF_T_MAX: i64 = i64::MAX;

fn cstr(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.push(0);
    v
}

/// safe_read(3): read once, retry on EINTR; returns bytes or -1.
fn safe_read(fd: i32, buf: &mut [u8]) -> isize {
    loop {
        // SAFETY: read into caller buffer.
        let r = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, buf.len()) };
        if r >= 0 {
            return r;
        }
        let e = errno();
        if e == libc::EINTR {
            continue;
        }
        if e == libc::EINVAL && buf.len() > isize::MAX as usize {
            // SYS_BUFSIZE_MAX — unreachable on 64-bit
            return -1;
        }
        return -1;
    }
}

/// write(2) all; returns Err(errno) on failure.
fn safe_write_all(fd: i32, buf: &[u8]) -> Result<(), i32> {
    let mut off = 0usize;
    while off < buf.len() {
        // SAFETY: write from slice.
        let n = unsafe { libc::write(fd, buf[off..].as_ptr() as *const _, buf.len() - off) };
        if n < 0 {
            let e = errno();
            if e == libc::EINTR {
                continue;
            }
            return Err(e);
        }
        off += n as usize;
    }
    Ok(())
}

thread_local! {
    static LAST_WRITE_ERR: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

thread_local! {
    static TAIL_PROG: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn set_tail_prog(p: &[u8]) {
    TAIL_PROG.with(|t| *t.borrow_mut() = p.to_vec());
}

fn tail_prog() -> Vec<u8> {
    TAIL_PROG.with(|t| t.borrow().clone())
}

/// error(EXIT_FAILURE, errno, "%s", quoteaf("standard output")) —
/// GNU quoteaf of "standard output" is 'standard output' (locale quotes).
fn xwrite_stdout(buf: &[u8]) {
    if buf.is_empty() {
        return;
    }
    // A previous flush failure makes every later fwrite fail in GNU;
    // surface the stored error immediately like fwrite < n_bytes does.
    let prev_err = LAST_WRITE_ERR.with(|c| c.get());
    if prev_err != 0 {
        let q = quoteaf(b"standard output");
        let prog = tail_prog();
        let mut body = b"error writing ".to_vec();
        body.extend_from_slice(&q);
        error_msg(&prog, 1, prev_err, &body);
    }
    // Buffer like stdio; auto-flush past 1 MiB, tracking write errors
    // the way a failed fwrite would (surfaced at the next fflush).
    OUT_BUF.with(|o| {
        let mut b = o.borrow_mut();
        b.extend_from_slice(buf);
        if b.len() > (1 << 20) {
            let head: Vec<u8> = std::mem::take(&mut *b);
            drop(b);
            if let Err(e) = safe_write_all(libc::STDOUT_FILENO, &head) {
                LAST_WRITE_ERR.with(|c| c.set(e));
            }
        }
    });
}

/// memrchr over buf[..n].
fn memrchr(buf: &[u8], n: usize, c: u8) -> Option<usize> {
    buf[..n].iter().rposition(|&b| b == c)
}

fn timespec_cmp(a_sec: i64, a_nsec: i64, b_sec: i64, b_nsec: i64) -> i64 {
    if a_sec != b_sec {
        return if a_sec < b_sec { -1 } else { 1 };
    }
    if a_nsec != b_nsec {
        return if a_nsec < b_nsec { -1 } else { 1 };
    }
    0
}

fn stat_mtime(st: &libc::stat) -> (i64, i64) {
    (st.st_mtime, st.st_mtime_nsec)
}

fn is_tailable_mode(mode: u32) -> bool {
    let m = mode & libc::S_IFMT;
    m == libc::S_IFREG || m == libc::S_IFIFO || m == libc::S_IFSOCK || m == libc::S_IFCHR
}

fn usable_st_size(st: &libc::stat) -> bool {
    let m = st.st_mode & libc::S_IFMT;
    (m == libc::S_IFREG || m == libc::S_IFLNK) && st.st_size >= 0
}

fn st_blksize(st: &libc::stat) -> i64 {
    st.st_blksize.max(512)
}

/// xlseek: lseek with GNU diagnostics on failure.
fn xlseek(prog: &[u8], fd: i32, offset: i64, whence: i32, filename: &[u8]) -> i64 {
    // SAFETY: lseek.
    let r = unsafe { libc::lseek(fd, offset, whence) };
    if r >= 0 {
        return r;
    }
    let e = errno();
    let s = offset.to_string();
    let body = match whence {
        libc::SEEK_SET => {
            let mut b = b"".to_vec();
            b.extend_from_slice(&quotef(filename));
            b.extend_from_slice(b": cannot seek to offset ");
            b.extend_from_slice(s.as_bytes());
            b
        }
        libc::SEEK_CUR => {
            let mut b = b"".to_vec();
            b.extend_from_slice(&quotef(filename));
            b.extend_from_slice(b": cannot seek to relative offset ");
            b.extend_from_slice(s.as_bytes());
            b
        }
        _ => {
            let mut b = b"".to_vec();
            b.extend_from_slice(&quotef(filename));
            b.extend_from_slice(b": cannot seek to end-relative offset ");
            b.extend_from_slice(s.as_bytes());
            b
        }
    };
    error_msg(prog, 1, e, &body);
    unreachable!()
}

fn dir_len(file: &[u8]) -> usize {
    // gnulib dir_len for Linux (no drive prefix, '//' not distinct).
    let prefix_length = if !file.is_empty() && file[0] == b'/' {
        1
    } else {
        0
    };
    let lc = last_component(file);
    let mut length = lc;
    while prefix_length < length && file[length - 1] == b'/' {
        length -= 1;
    }
    length
}

fn last_component(name: &[u8]) -> usize {
    // gnulib last_component for Linux.
    let mut base = 0usize;
    while base < name.len() && name[base] == b'/' {
        base += 1;
    }
    let mut last_was_slash = false;
    for (p, &ch) in name.iter().enumerate().skip(base) {
        if ch == b'/' {
            last_was_slash = true;
        } else if last_was_slash {
            base = p;
            last_was_slash = false;
        }
    }
    base
}

/// xnanosleep(seconds): nanosleep loop on EINTR.
fn xnanosleep(seconds: f64) -> i32 {
    let mut ts = libc::timespec {
        tv_sec: seconds.trunc() as i64,
        tv_nsec: ((seconds - seconds.trunc()) * 1e9) as i64,
    };
    loop {
        let mut rem = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: nanosleep.
        let r = unsafe { libc::nanosleep(&ts, &mut rem) };
        if r == 0 {
            return 0;
        }
        let e = errno();
        if e != libc::EINTR && e != 0 {
            return -1;
        }
        ts = rem;
    }
}

fn kill0(pid: i32) -> i32 {
    // SAFETY: kill(pid, 0) probe.
    unsafe { libc::kill(pid, 0) }
}

/// iopoll(-1, STDOUT_FILENO, false) == IOPOLL_BROKEN_OUTPUT check:
/// nonblocking poll on stdout for POLLERR|POLLHUP|POLLNVAL.
fn stdout_broken() -> bool {
    let mut pfd = libc::pollfd {
        fd: libc::STDOUT_FILENO,
        events: 0,
        revents: 0,
    };
    // SAFETY: poll on one fd, timeout 0.
    let r = unsafe { libc::poll(&mut pfd, 1, 0) };
    if r <= 0 {
        return false;
    }
    pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0
}

fn die_pipe(prog: &[u8]) -> ! {
    // GNU raises SIGPIPE (default disposition kills the process);
    // if ignored/blocked, exit(EXIT_FAILURE).
    // SAFETY: raise signal.
    unsafe {
        libc::raise(libc::SIGPIPE);
    }
    let _ = prog;
    xexit(1);
}

// ---- is_local_fs_type (src/fs-is-local.h) ------------------------

fn is_local_fs_type(magic: u64) -> i32 {
    match magic {
        0x5A3C69F0 => 1, // S_MAGIC_AAFS
        0x61636673 => 0, // S_MAGIC_ACFS
        0xADF5 => 1,     // S_MAGIC_ADFS
        0xADFF => 1,     // S_MAGIC_AFFS
        0x5346414F => 0, // S_MAGIC_AFS
        0x09041934 => 1, // S_MAGIC_ANON_INODE_FS
        0x61756673 => 0, // S_MAGIC_AUFS
        0x0187 => 1,     // S_MAGIC_AUTOFS
        0x13661366 => 1, // S_MAGIC_BALLOON_KVM
        0x42465331 => 1, // S_MAGIC_BEFS
        0x62646576 => 1, // S_MAGIC_BDEVFS
        0x1BADFACE => 1, // S_MAGIC_BFS
        0x6C6F6F70 => 1, // S_MAGIC_BINDERFS
        0xCAFE4A11 => 1, // S_MAGIC_BPF_FS
        0x42494E4D => 1, // S_MAGIC_BINFMTFS
        0x9123683E => 1, // S_MAGIC_BTRFS
        0x73727279 => 1, // S_MAGIC_BTRFS_TEST
        0x00C36400 => 0, // S_MAGIC_CEPH
        0x0027E0EB => 1, // S_MAGIC_CGROUP
        0x63677270 => 1, // S_MAGIC_CGROUP2
        0xFF534D42 => 0, // S_MAGIC_CIFS
        0x73757245 => 0, // S_MAGIC_CODA
        0x012FF7B7 => 1, // S_MAGIC_COH
        0x62656570 => 1, // S_MAGIC_CONFIGFS
        0x28CD3D45 => 1, // S_MAGIC_CRAMFS
        0x453DCD28 => 1, // S_MAGIC_CRAMFS_WEND
        0x64646178 => 1, // S_MAGIC_DAXFS
        0x64626720 => 1, // S_MAGIC_DEBUGFS
        0x1373 => 1,     // S_MAGIC_DEVFS
        0x454D444D => 1, // S_MAGIC_DEVMEM
        0x1CD1 => 1,     // S_MAGIC_DEVPTS
        0x444D4142 => 1, // S_MAGIC_DMA_BUF
        0xF15F => 1,     // S_MAGIC_ECRYPTFS
        0xDE5E81E4 => 1, // S_MAGIC_EFIVARFS
        0x00414A53 => 1, // S_MAGIC_EFS
        0xE0F5E1E2 => 1, // S_MAGIC_EROFS_V1
        0x2011BAB0 => 1, // S_MAGIC_EXFAT
        0x45584653 => 1, // S_MAGIC_EXFS
        0x5DF5 => 1,     // S_MAGIC_EXOFS
        0x137D => 1,     // S_MAGIC_EXT
        0xEF53 => 1,     // S_MAGIC_EXT2
        0xEF51 => 1,     // S_MAGIC_EXT2_OLD
        0xF2F52010 => 1, // S_MAGIC_F2FS
        0x4006 => 1,     // S_MAGIC_FAT
        0x19830326 => 0, // S_MAGIC_FHGFS
        0x65735546 => 0, // S_MAGIC_FUSEBLK
        0x65735543 => 0, // S_MAGIC_FUSECTL
        0x0BAD1DEA => 1, // S_MAGIC_FUTEXFS
        0x01161970 => 0, // S_MAGIC_GFS
        0x47504653 => 0, // S_MAGIC_GPFS
        0x4244 => 1,     // S_MAGIC_HFS
        0x482B => 1,     // S_MAGIC_HFS_PLUS
        0x4858 => 1,     // S_MAGIC_HFS_X
        0x00C0FFEE => 1, // S_MAGIC_HOSTFS
        0xF995E849 => 1, // S_MAGIC_HPFS
        0x958458F6 => 1, // S_MAGIC_HUGETLBFS
        0x11307854 => 1, // S_MAGIC_MTD_INODE_FS
        0x013111A8 => 0, // S_MAGIC_IBRIX
        0x2BAD1DEA => 1, // S_MAGIC_INOTIFYFS
        0x9660 => 1,     // S_MAGIC_ISOFS
        0x4004 => 1,     // S_MAGIC_ISOFS_R_WIN
        0x4000 => 1,     // S_MAGIC_ISOFS_WIN
        0x07C0 => 1,     // S_MAGIC_JFFS
        0x72B6 => 1,     // S_MAGIC_JFFS2
        0x3153464A => 1, // S_MAGIC_JFS
        0x6B414653 => 0, // S_MAGIC_KAFS
        0xC97E8168 => 1, // S_MAGIC_LOGFS
        0x0BD00BD0 => 0, // S_MAGIC_LUSTRE
        0x5346314D => 1, // S_MAGIC_M1FS
        0x137F => 1,     // S_MAGIC_MINIX
        0x138F => 1,     // S_MAGIC_MINIX_30
        0x2468 => 1,     // S_MAGIC_MINIX_V2
        0x2478 => 1,     // S_MAGIC_MINIX_V2_30
        0x4D5A => 1,     // S_MAGIC_MINIX_V3
        0x19800202 => 1, // S_MAGIC_MQUEUE
        0x4D44 => 1,     // S_MAGIC_MSDOS
        0x564C => 0,     // S_MAGIC_NCP
        0x6969 => 0,     // S_MAGIC_NFS
        0x6E667364 => 0, // S_MAGIC_NFSD
        0x3434 => 1,     // S_MAGIC_NILFS
        0x6E736673 => 1, // S_MAGIC_NSFS
        0x5346544E => 1, // S_MAGIC_NTFS
        0x9FA1 => 1,     // S_MAGIC_OPENPROM
        0x7461636F => 0, // S_MAGIC_OCFS2
        0x794C7630 => 0, // S_MAGIC_OVERLAYFS
        0xAAD7AAEA => 0, // S_MAGIC_PANFS
        0x50495045 => 0, // S_MAGIC_PIPEFS
        0xC7571590 => 1, // S_MAGIC_PPC_CMM
        0x7C7C6673 => 0, // S_MAGIC_PRL_FS
        0x9FA0 => 1,     // S_MAGIC_PROC
        0x6165676C => 1, // S_MAGIC_PSTOREFS
        0x002F => 1,     // S_MAGIC_QNX4
        0x68191122 => 1, // S_MAGIC_QNX6
        0x858458F6 => 1, // S_MAGIC_RAMFS
        0x07655821 => 1, // S_MAGIC_RDTGROUP
        0x52654973 => 1, // S_MAGIC_REISERFS
        0x7275 => 1,     // S_MAGIC_ROMFS
        0x67596969 => 1, // S_MAGIC_RPC_PIPEFS
        0x5DCA2DF5 => 1, // S_MAGIC_SDCARDFS
        0x5345434D => 1, // S_MAGIC_SECRETMEM
        0x73636673 => 1, // S_MAGIC_SECURITYFS
        0xF97CFF8C => 1, // S_MAGIC_SELINUX
        0x43415D53 => 1, // S_MAGIC_SMACK
        0x517B => 0,     // S_MAGIC_SMB
        0xFE534D42 => 0, // S_MAGIC_SMB2
        0xBEEFDEAD => 0, // S_MAGIC_SNFS
        0x534F434B => 1, // S_MAGIC_SOCKFS
        0x73717368 => 1, // S_MAGIC_SQUASHFS
        0x62656572 => 1, // S_MAGIC_SYSFS
        0x012FF7B6 => 1, // S_MAGIC_SYSV2
        0x012FF7B5 => 1, // S_MAGIC_SYSV4
        0x01021994 => 1, // S_MAGIC_TMPFS
        0x74726163 => 1, // S_MAGIC_TRACEFS
        0x24051905 => 1, // S_MAGIC_UBIFS
        0x15013346 => 1, // S_MAGIC_UDF
        0x00011954 => 1, // S_MAGIC_UFS
        0x54190100 => 1, // S_MAGIC_UFS_BYTESWAPPED
        0x9FA2 => 1,     // S_MAGIC_USBDEVFS
        0x01021997 => 1, // S_MAGIC_V9FS
        0x786F4256 => 0, // S_MAGIC_VBOXSF
        0xBACBACBC => 0, // S_MAGIC_VMHGFS
        0xA501FCF5 => 0, // S_MAGIC_VXFS
        0x565A4653 => 1, // S_MAGIC_VZFS
        0x53464846 => 1, // S_MAGIC_WSLFS
        0xABBA1974 => 1, // S_MAGIC_XENFS
        0x012FF7B4 => 1, // S_MAGIC_XENIX
        0x58465342 => 1, // S_MAGIC_XFS
        0x012FD16D => 1, // S_MAGIC_XIAFS
        0x0033 => 1,     // S_MAGIC_Z3FOLD
        0x2FC12FC1 => 1, // S_MAGIC_ZFS
        0x5A4F4653 => 1, // S_MAGIC_ZONEFS
        0x58295829 => 1, // S_MAGIC_ZSMALLOC
        _ => -1,
    }
}

/// fremote(fd, name): true unless fstatfs says local.
fn fremote(prog: &[u8], fd: i32, name: &[u8]) -> bool {
    // SAFETY: fstatfs.
    let mut buf: libc::statfs = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::fstatfs(fd, &mut buf) };
    if r != 0 {
        let e = errno();
        // ENOSYS on pipes → treat as remote silently.
        if e != libc::ENOSYS {
            let mut b = b"cannot determine location of ".to_vec();
            b.extend_from_slice(&quoteaf(name));
            b.extend_from_slice(b". reverting to polling");
            error_msg(prog, 0, e, &b);
        }
        return true;
    }
    is_local_fs_type(buf.f_type as u64) <= 0
}

// ---- File_spec and core engine -----------------------------------

#[derive(Clone)]
struct FileSpec {
    name: Vec<u8>,
    size: i64,
    mtime_sec: i64,
    mtime_nsec: i64,
    dev: u64,
    ino: u64,
    mode: u32,
    ignore: bool,
    remote: bool,
    tailable: bool,
    fd: i32,
    errnum: i32,
    blocking: i32, // 1 clear, 0 set, -1 unknown
    wd: i32,
    parent_wd: i32,
    basename_start: usize,
    n_unchanged_stats: u64,
}

impl FileSpec {
    fn new(name: Vec<u8>) -> Self {
        FileSpec {
            name,
            size: 0,
            mtime_sec: 0,
            mtime_nsec: 0,
            dev: 0,
            ino: 0,
            mode: 0,
            ignore: false,
            remote: false,
            tailable: false,
            fd: -1,
            errnum: 0,
            blocking: -1,
            wd: -1,
            parent_wd: -1,
            basename_start: 0,
            n_unchanged_stats: 0,
        }
    }
}

fn pretty_name(f: &FileSpec) -> Vec<u8> {
    if f.name == b"-" {
        b"standard input".to_vec()
    } else {
        f.name.clone()
    }
}

struct Tail {
    prog: Vec<u8>,
    count_lines: bool,
    forever: bool,
    from_start: bool,
    print_headers: bool,
    line_end: u8,
    reopen_inaccessible_files: bool,
    follow_mode: i32, // 1=name 2=descriptor
    max_n_unchanged_stats: u64,
    pid: i32,
    presume_input_pipe: bool,
    disable_inotify: bool,
    monitor_output: bool,
    have_read_stdin: bool,
    files: Vec<FileSpec>,
    first_header: bool,
}

impl Tail {
    fn new(prog: Vec<u8>) -> Self {
        Tail {
            prog,
            count_lines: true,
            forever: false,
            from_start: false,
            print_headers: false,
            line_end: b'\n',
            reopen_inaccessible_files: false,
            follow_mode: 2,
            max_n_unchanged_stats: DEFAULT_MAX_N_UNCHANGED_STATS,
            pid: 0,
            presume_input_pipe: false,
            disable_inotify: false,
            monitor_output: false,
            have_read_stdin: false,
            files: Vec::new(),
            first_header: true,
        }
    }

    fn error(&self, status: i32, err: i32, body: &[u8]) {
        error_msg(&self.prog, status, err, body);
    }

    fn quote_name(&self, f: &FileSpec) -> Vec<u8> {
        quoteaf(&pretty_name(f))
    }

    fn write_header(&mut self, pretty: &[u8]) {
        let mut m = Vec::new();
        if !self.first_header {
            m.push(b'\n');
        }
        m.extend_from_slice(b"==> ");
        m.extend_from_slice(pretty);
        m.extend_from_slice(b" <==\n");
        self.first_header = false;
        pouts(&m);
    }

    fn dump_remainder(&mut self, want_header: bool, pretty: &[u8], fd: i32, n_bytes: u64) -> u64 {
        let mut n_written = 0u64;
        let mut n_remaining = n_bytes;
        let mut header = want_header;
        let mut buf = vec![0u8; BUFSIZ_];
        loop {
            let n = n_remaining.min(BUFSIZ_ as u64) as usize;
            let bytes_read = safe_read(fd, &mut buf[..n]);
            if bytes_read < 0 {
                let e = errno();
                if e != libc::EAGAIN {
                    let mut b = b"error reading ".to_vec();
                    b.extend_from_slice(&quoteaf(pretty));
                    self.error(1, e, &b);
                }
                break;
            }
            if bytes_read == 0 {
                break;
            }
            if header {
                self.write_header(pretty);
                header = false;
            }
            xwrite_stdout(&buf[..bytes_read as usize]);
            n_written += bytes_read as u64;
            if n_bytes != COPY_TO_EOF {
                n_remaining -= bytes_read as u64;
                if n_remaining == 0 || n_bytes == COPY_A_BUFFER {
                    break;
                }
            }
        }
        n_written
    }

    /// file_lines: print last n_lines of regular file via backward scan.
    fn file_lines(
        &mut self,
        pretty: &[u8],
        fd: i32,
        n_lines: u64,
        start_pos: i64,
        end_pos: i64,
        read_pos: &mut u64,
    ) -> bool {
        let mut buffer = vec![0u8; BUFSIZ_];
        if n_lines == 0 {
            return true;
        }
        let span = end_pos - start_pos;
        let mut bytes_read = (span.rem_euclid(BUFSIZ_ as i64)) as usize;
        if bytes_read == 0 {
            bytes_read = BUFSIZ_;
        }
        let mut pos = end_pos - bytes_read as i64;
        xlseek(&self.prog, fd, pos, libc::SEEK_SET, pretty);
        let br = safe_read(fd, &mut buffer[..bytes_read]);
        if br < 0 {
            let e = errno();
            let mut b = b"error reading ".to_vec();
            b.extend_from_slice(&quoteaf(pretty));
            self.error(0, e, &b);
            return false;
        }
        let mut bytes_read = br as usize;
        *read_pos = (pos + bytes_read as i64) as u64;

        let mut n_lines = n_lines;
        // Count the incomplete line on files that don't end with line_end.
        if bytes_read > 0 && buffer[bytes_read - 1] != self.line_end {
            n_lines = n_lines.saturating_sub(1);
        }

        loop {
            // Scan backward, counting line_end in this bufferfull.
            let mut n = bytes_read;
            while n > 0 {
                let nl = match memrchr(&buffer, n, self.line_end) {
                    Some(i) => i,
                    None => break,
                };
                n = nl;
                if n_lines == 0 {
                    // Output part after this newline, then the remainder.
                    xwrite_stdout(&buffer[nl + 1..bytes_read]);
                    *read_pos += self.dump_remainder(
                        false,
                        pretty,
                        fd,
                        (end_pos - (pos + bytes_read as i64)) as u64,
                    );
                    return true;
                }
                n_lines -= 1;
            }
            // Not enough newlines in that bufferfull.
            if pos == start_pos {
                // Not enough lines; print everything from start_pos.
                xlseek(&self.prog, fd, start_pos, libc::SEEK_SET, pretty);
                *read_pos = (start_pos
                    + self.dump_remainder(false, pretty, fd, end_pos as u64) as i64)
                    as u64;
                return true;
            }
            pos -= BUFSIZ_ as i64;
            xlseek(&self.prog, fd, pos, libc::SEEK_SET, pretty);
            let br = safe_read(fd, &mut buffer[..]);
            if br < 0 {
                let e = errno();
                let mut b = b"error reading ".to_vec();
                b.extend_from_slice(&quoteaf(pretty));
                self.error(0, e, &b);
                return false;
            }
            bytes_read = br as usize;
            *read_pos = (pos + bytes_read as i64) as u64;
            if bytes_read == 0 {
                return true;
            }
        }
    }

    /// pipe_lines: last n_lines of a pipe via linked LBUFFERs.
    /// Equivalent to GNU's linked list using a VecDeque of buffers.
    fn pipe_lines(&mut self, pretty: &[u8], fd: i32, n_lines: u64, read_pos: &mut u64) -> bool {
        struct LBuf {
            buffer: Vec<u8>,
            nbytes: usize,
            nlines: usize,
        }
        use std::collections::VecDeque;
        let mut bufs: VecDeque<LBuf> = VecDeque::new();
        bufs.push_back(LBuf {
            buffer: vec![0u8; BUFSIZ_],
            nbytes: 0,
            nlines: 0,
        });
        let mut tmp = vec![0u8; BUFSIZ_];
        let mut total_lines: u64 = 0;
        let mut ok = true;
        let mut n_read: isize;
        loop {
            n_read = safe_read(fd, &mut tmp[..]);
            if n_read <= 0 {
                break;
            }
            let nr = n_read as usize;
            *read_pos += n_read as u64;
            let mut t_nlines = 0usize;
            {
                let mut p = 0usize;
                while let Some(i) = tmp[..nr][p..].iter().position(|&b| b == self.line_end) {
                    p += i + 1;
                    t_nlines += 1;
                }
            }
            total_lines += t_nlines as u64;
            let back_nbytes = bufs.back().map(|b| b.nbytes).unwrap_or(0);
            if nr + back_nbytes < BUFSIZ_ {
                let back = bufs.back_mut().unwrap();
                back.buffer[back.nbytes..back.nbytes + nr].copy_from_slice(&tmp[..nr]);
                back.nbytes += nr;
                back.nlines += t_nlines;
            } else {
                bufs.push_back(LBuf {
                    buffer: tmp[..nr].to_vec(),
                    nbytes: nr,
                    nlines: t_nlines,
                });
                let front_nl = bufs.front().map(|b| b.nlines as u64).unwrap_or(0);
                if total_lines - front_nl > n_lines {
                    total_lines -= front_nl;
                    bufs.pop_front();
                }
            }
        }
        if n_read < 0 {
            let e = errno();
            let mut b = b"error reading ".to_vec();
            b.extend_from_slice(&quoteaf(pretty));
            self.error(0, e, &b);
            ok = false;
        } else {
            // If the file is empty, bail out.
            let last_nbytes = bufs.back().map(|b| b.nbytes).unwrap_or(0);
            if last_nbytes != 0 && n_lines != 0 {
                // Count the incomplete line on files that don't end with newline.
                let last_is_partial = {
                    let back = bufs.back().unwrap();
                    back.buffer[back.nbytes - 1] != self.line_end
                };
                if last_is_partial {
                    bufs.back_mut().unwrap().nlines += 1;
                    total_lines += 1;
                }
                // Skip unneeded buffers.
                while bufs.len() > 1 {
                    let tn = bufs.front().unwrap().nlines as u64;
                    if total_lines - tn > n_lines {
                        total_lines -= tn;
                        bufs.pop_front();
                    } else {
                        break;
                    }
                }
                // Find correct beginning then print rest.
                let mut iter = bufs.into_iter();
                let first = iter.next().unwrap();
                let beg_off = if total_lines > n_lines {
                    let skip = (total_lines - n_lines) as usize;
                    let mut p = 0usize;
                    for _ in 0..skip {
                        let i = first.buffer[p..first.nbytes]
                            .iter()
                            .position(|&b| b == self.line_end)
                            .unwrap_or(first.nbytes - p - 1);
                        p += i + 1;
                    }
                    p
                } else {
                    0
                };
                xwrite_stdout(&first.buffer[beg_off..first.nbytes]);
                for b in iter {
                    xwrite_stdout(&b.buffer[..b.nbytes]);
                }
            }
        }
        ok
    }

    /// pipe_bytes: last n_bytes of a pipe.
    fn pipe_bytes(&mut self, pretty: &[u8], fd: i32, n_bytes: u64, read_pos: &mut u64) -> bool {
        struct CBuf {
            buffer: Vec<u8>,
            nbytes: usize,
        }
        use std::collections::VecDeque;
        let mut bufs: VecDeque<CBuf> = VecDeque::new();
        bufs.push_back(CBuf {
            buffer: vec![0u8; BUFSIZ_],
            nbytes: 0,
        });
        let mut tmp = vec![0u8; BUFSIZ_];
        let mut total_bytes: u64 = 0;
        let mut ok = true;
        let mut n_read: isize;
        loop {
            n_read = safe_read(fd, &mut tmp[..]);
            if n_read <= 0 {
                break;
            }
            let nr = n_read as usize;
            *read_pos += n_read as u64;
            total_bytes += nr as u64;
            let back_nbytes = bufs.back().map(|b| b.nbytes).unwrap_or(0);
            if nr + back_nbytes < BUFSIZ_ {
                let back = bufs.back_mut().unwrap();
                back.buffer[back.nbytes..back.nbytes + nr].copy_from_slice(&tmp[..nr]);
                back.nbytes += nr;
            } else {
                bufs.push_back(CBuf {
                    buffer: tmp[..nr].to_vec(),
                    nbytes: nr,
                });
                let front_nb = bufs.front().map(|b| b.nbytes as u64).unwrap_or(0);
                if total_bytes - front_nb > n_bytes {
                    total_bytes -= front_nb;
                    bufs.pop_front();
                }
            }
        }
        if n_read < 0 {
            let e = errno();
            let mut b = b"error reading ".to_vec();
            b.extend_from_slice(&quoteaf(pretty));
            self.error(0, e, &b);
            ok = false;
        } else {
            // Skip unneeded buffers.
            while bufs.len() > 1 {
                let tn = bufs.front().unwrap().nbytes as u64;
                if total_bytes - tn > n_bytes {
                    total_bytes -= tn;
                    bufs.pop_front();
                } else {
                    break;
                }
            }
            let mut iter = bufs.into_iter();
            let first = iter.next().unwrap();
            let i = if total_bytes > n_bytes {
                (total_bytes - n_bytes) as usize
            } else {
                0
            };
            xwrite_stdout(&first.buffer[i..first.nbytes]);
            for b in iter {
                xwrite_stdout(&b.buffer[..b.nbytes]);
            }
        }
        ok
    }

    /// start_bytes: skip n_bytes from start of pipe, print extra read.
    fn start_bytes(&mut self, pretty: &[u8], fd: i32, n_bytes: u64, read_pos: &mut u64) -> i32 {
        let mut buffer = vec![0u8; BUFSIZ_];
        let mut n_bytes = n_bytes;
        while n_bytes > 0 {
            let bytes_read = safe_read(fd, &mut buffer[..]);
            if bytes_read == 0 {
                return -1;
            }
            if bytes_read < 0 {
                let e = errno();
                let mut b = b"error reading ".to_vec();
                b.extend_from_slice(&quoteaf(pretty));
                self.error(0, e, &b);
                return 1;
            }
            *read_pos += bytes_read as u64;
            let br = bytes_read as u64;
            if br <= n_bytes {
                n_bytes -= br;
            } else {
                let n_remaining = (br - n_bytes) as usize;
                xwrite_stdout(&buffer[n_bytes as usize..n_bytes as usize + n_remaining]);
                break;
            }
        }
        0
    }

    /// start_lines: skip n_lines at start, print rest of buffer.
    fn start_lines(&mut self, pretty: &[u8], fd: i32, mut n_lines: u64, read_pos: &mut u64) -> i32 {
        if n_lines == 0 {
            return 0;
        }
        let mut buffer = vec![0u8; BUFSIZ_];
        loop {
            let bytes_read = safe_read(fd, &mut buffer[..]);
            if bytes_read == 0 {
                return -1;
            }
            if bytes_read < 0 {
                let e = errno();
                let mut b = b"error reading ".to_vec();
                b.extend_from_slice(&quoteaf(pretty));
                self.error(0, e, &b);
                return 1;
            }
            let buffer_end = bytes_read as usize;
            *read_pos += bytes_read as u64;
            let mut p = 0usize;
            while let Some(i) = buffer[p..buffer_end]
                .iter()
                .position(|&b| b == self.line_end)
            {
                p += i + 1;
                n_lines -= 1;
                if n_lines == 0 {
                    if p < buffer_end {
                        xwrite_stdout(&buffer[p..buffer_end]);
                    }
                    return 0;
                }
            }
        }
    }

    /// tail_bytes: output last n_bytes (or from n_bytes with +).
    fn tail_bytes(&mut self, pretty: &[u8], fd: i32, n_bytes: u64, read_pos: &mut u64) -> bool {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat.
        if unsafe { libc::fstat(fd, &mut st) } != 0 {
            let e = errno();
            let mut b = b"cannot fstat ".to_vec();
            b.extend_from_slice(&quoteaf(pretty));
            self.error(0, e, &b);
            return false;
        }
        let mut n_bytes = n_bytes;
        if self.from_start {
            let mut done = false;
            if !self.presume_input_pipe && n_bytes <= OFF_T_MAX as u64 {
                let is_reg = (st.st_mode & libc::S_IFMT) == libc::S_IFREG;
                let ok = if is_reg {
                    xlseek(&self.prog, fd, n_bytes as i64, libc::SEEK_CUR, pretty) >= 0
                } else {
                    // SAFETY: lseek.
                    (unsafe { libc::lseek(fd, n_bytes as i64, libc::SEEK_CUR) }) != -1
                };
                if ok {
                    *read_pos += n_bytes;
                    done = true;
                }
            }
            if !done {
                let t = self.start_bytes(pretty, fd, n_bytes, read_pos);
                if t != 0 {
                    return t < 0;
                }
            }
            n_bytes = COPY_TO_EOF;
        } else {
            let mut end_pos: i64 = -1;
            let mut current_pos: i64 = -1;
            if !self.presume_input_pipe && n_bytes <= OFF_T_MAX as u64 {
                if usable_st_size(&st) {
                    end_pos = st.st_size;
                } else {
                    // SAFETY: lseek.
                    let r = unsafe { libc::lseek(fd, -(n_bytes as i64), libc::SEEK_END) };
                    if r != -1 {
                        current_pos = r;
                        end_pos = current_pos + n_bytes as i64;
                    }
                }
            }
            if end_pos <= st_blksize(&st) {
                return self.pipe_bytes(pretty, fd, n_bytes, read_pos);
            }
            if current_pos == -1 {
                current_pos = xlseek(&self.prog, fd, 0, libc::SEEK_CUR, pretty);
            }
            if current_pos < end_pos {
                let bytes_remaining = end_pos - current_pos;
                if (n_bytes as i128) < bytes_remaining as i128 {
                    current_pos = end_pos - n_bytes as i64;
                    xlseek(&self.prog, fd, current_pos, libc::SEEK_SET, pretty);
                }
            }
            *read_pos = current_pos as u64;
        }
        *read_pos += self.dump_remainder(false, pretty, fd, n_bytes);
        true
    }

    /// tail_lines: output last n_lines (or skip n_lines-1 with +).
    fn tail_lines(&mut self, pretty: &[u8], fd: i32, n_lines: u64, read_pos: &mut u64) -> bool {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: fstat.
        if unsafe { libc::fstat(fd, &mut st) } != 0 {
            let e = errno();
            let mut b = b"cannot fstat ".to_vec();
            b.extend_from_slice(&quoteaf(pretty));
            self.error(0, e, &b);
            return false;
        }
        if self.from_start {
            let t = self.start_lines(pretty, fd, n_lines, read_pos);
            if t != 0 {
                return t < 0;
            }
            *read_pos += self.dump_remainder(false, pretty, fd, COPY_TO_EOF);
        } else {
            let mut start_pos: i64 = -1;
            let end_pos: i64;
            let mut positioned = false;
            if !self.presume_input_pipe && (st.st_mode & libc::S_IFMT) == libc::S_IFREG {
                // SAFETY: lseek.
                start_pos = unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) };
                if start_pos != -1 {
                    // SAFETY: lseek.
                    end_pos = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
                    positioned = end_pos != -1;
                } else {
                    end_pos = -1;
                }
            } else {
                end_pos = -1;
            }
            if positioned && start_pos < end_pos {
                *read_pos = end_pos as u64;
                if end_pos != 0
                    && !self.file_lines(pretty, fd, n_lines, start_pos, end_pos, read_pos)
                {
                    return false;
                }
            } else {
                if start_pos != -1 {
                    xlseek(&self.prog, fd, start_pos, libc::SEEK_SET, pretty);
                }
                return self.pipe_lines(pretty, fd, n_lines, read_pos);
            }
        }
        true
    }

    fn tail(&mut self, filename: &[u8], fd: i32, n_units: u64, read_pos: &mut u64) -> bool {
        *read_pos = 0;
        if self.count_lines {
            self.tail_lines(filename, fd, n_units, read_pos)
        } else {
            self.tail_bytes(filename, fd, n_units, read_pos)
        }
    }

    /// record_open_fd
    fn record_open_fd(&mut self, idx: usize, fd: i32, size: i64, st: &libc::stat, blocking: i32) {
        let f = &mut self.files[idx];
        f.fd = fd;
        f.size = size;
        let (s, n) = stat_mtime(st);
        f.mtime_sec = s;
        f.mtime_nsec = n;
        f.dev = st.st_dev;
        f.ino = st.st_ino;
        f.mode = st.st_mode;
        f.blocking = blocking;
        f.n_unchanged_stats = 0;
        f.ignore = false;
    }

    fn close_fd(&self, fd: i32, filename: &[u8]) {
        if fd != -1 && fd != libc::STDIN_FILENO {
            // SAFETY: close.
            if unsafe { libc::close(fd) } != 0 {
                let e = errno();
                let mut b = b"closing ".to_vec();
                b.extend_from_slice(&quoteaf(filename));
                let mut b2 = format!(" (fd={})", fd).into_bytes();
                b.append(&mut b2);
                self.error(0, e, &b);
            }
        }
    }

    /// tail_file: display last n_units of one file.
    fn tail_file(&mut self, idx: usize, n_units: u64) -> bool {
        let is_stdin = self.files[idx].name == b"-";

        let fd = if is_stdin {
            self.have_read_stdin = true;
            libc::STDIN_FILENO
        } else {
            let path = cstr(&self.files[idx].name);
            // SAFETY: open.
            unsafe { libc::open(path.as_ptr() as *const _, libc::O_RDONLY) }
        };
        self.files[idx].tailable = !(self.reopen_inaccessible_files && fd == -1);
        let mut ok;
        if fd == -1 {
            if self.forever {
                self.files[idx].fd = -1;
                self.files[idx].errnum = errno();
                self.files[idx].ignore = !self.reopen_inaccessible_files;
                self.files[idx].ino = 0;
                self.files[idx].dev = 0;
            }
            let mut b = b"cannot open ".to_vec();
            b.extend_from_slice(&self.quote_name(&self.files[idx]));
            b.extend_from_slice(b" for reading");
            self.error(0, errno(), &b);
            ok = false;
        } else {
            let mut read_pos = 0u64;
            if self.print_headers {
                let p = pretty_name(&self.files[idx]);
                self.write_header(&p);
            }
            let pretty = pretty_name(&self.files[idx]);
            ok = self.tail(&pretty, fd, n_units, &mut read_pos);
            if self.forever {
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: fstat.
                if unsafe { libc::fstat(fd, &mut st) } < 0 {
                    ok = false;
                    self.files[idx].errnum = errno();
                    let mut b = b"error reading ".to_vec();
                    b.extend_from_slice(&quoteaf(&pretty));
                    self.error(0, self.files[idx].errnum, &b);
                } else if !is_tailable_mode(st.st_mode as u32) {
                    ok = false;
                    self.files[idx].errnum = -1;
                    self.files[idx].tailable = false;
                    self.files[idx].ignore = !self.reopen_inaccessible_files;
                    let mut b = b"".to_vec();
                    b.extend_from_slice(&quotef(&pretty));
                    b.extend_from_slice(b": cannot follow end of this type of file");
                    if self.files[idx].ignore {
                        b.extend_from_slice(b"; giving up on this name");
                    }
                    self.error(0, 0, &b);
                }
                if !ok {
                    self.files[idx].ignore = !self.reopen_inaccessible_files;
                    self.close_fd(fd, &pretty);
                    self.files[idx].fd = -1;
                } else {
                    self.record_open_fd(
                        idx,
                        fd,
                        read_pos as i64,
                        &st,
                        if is_stdin { -1 } else { 1 },
                    );
                    self.files[idx].remote = fremote(&self.prog, fd, &pretty);
                }
            } else if !is_stdin {
                // SAFETY: close.
                if unsafe { libc::close(fd) } != 0 {
                    let e = errno();
                    let mut b = b"error reading ".to_vec();
                    b.extend_from_slice(&quoteaf(&pretty));
                    self.error(0, e, &b);
                    ok = false;
                }
            }
        }
        ok
    }
}

// ---- follow machinery ---------------------------------------------

fn stat_path(path: &[u8], follow: bool) -> Result<libc::stat, i32> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let p = cstr(path);
    // SAFETY: stat/lstat.
    let r = unsafe {
        if follow {
            libc::stat(p.as_ptr() as *const _, &mut st)
        } else {
            libc::lstat(p.as_ptr() as *const _, &mut st)
        }
    };
    if r == 0 {
        Ok(st)
    } else {
        Err(errno())
    }
}

fn fstat_fd(fd: i32) -> Result<libc::stat, i32> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: fstat.
    if unsafe { libc::fstat(fd, &mut st) } == 0 {
        Ok(st)
    } else {
        Err(errno())
    }
}

fn isatty_fd(fd: i32) -> bool {
    // SAFETY: isatty.
    (unsafe { libc::isatty(fd) }) == 1
}

fn fcntl_get(fd: i32) -> i32 {
    // SAFETY: fcntl.
    unsafe { libc::fcntl(fd, libc::F_GETFL) }
}

fn fcntl_setfl(fd: i32, flags: i32) -> i32 {
    // SAFETY: fcntl.
    unsafe { libc::fcntl(fd, libc::F_SETFL, flags) }
}

fn out_flush_res() -> Result<(), i32> {
    let head: Vec<u8> = OUT_BUF.with(|o| std::mem::take(&mut *o.borrow_mut()));
    if head.is_empty() {
        return Ok(());
    }
    safe_write_all(libc::STDOUT_FILENO, &head)
}

/// any_live_files
fn any_live_files(t: &Tail) -> bool {
    if t.reopen_inaccessible_files && t.follow_mode == 1 {
        return true;
    }
    for f in &t.files {
        if f.fd >= 0 {
            return true;
        }
        if !f.ignore && t.reopen_inaccessible_files {
            return true;
        }
    }
    false
}

impl Tail {
    /// recheck: open/fstat F->name and handle changes.
    fn recheck(&mut self, idx: usize, blocking: bool) {
        let name = self.files[idx].name.clone();
        let is_stdin = name == b"-";
        let pretty = pretty_name(&self.files[idx]);
        let fd = if is_stdin {
            libc::STDIN_FILENO
        } else {
            let p = cstr(&name);
            let flags = libc::O_RDONLY | if blocking { 0 } else { libc::O_NONBLOCK };
            // SAFETY: open.
            unsafe { libc::open(p.as_ptr() as *const _, flags) }
        };
        let was_tailable = self.files[idx].tailable;
        let prev_errnum = self.files[idx].errnum;
        let mut new_stats: libc::stat = unsafe { std::mem::zeroed() };
        let mut stat_err = 0;

        self.files[idx].tailable = !(self.reopen_inaccessible_files && fd == -1);

        let mut ok = true;
        // symlink-replacement check (inotify builds only diagnose this)
        if !self.disable_inotify {
            if let Ok(st) = stat_path(&name, false) {
                if (st.st_mode & libc::S_IFMT) == libc::S_IFLNK {
                    ok = false;
                    self.files[idx].errnum = -1;
                    self.files[idx].ignore = true;
                    let mut b = b"".to_vec();
                    b.extend_from_slice(&quoteaf(&pretty));
                    b.extend_from_slice(b" has been replaced with an untailable symbolic link");
                    self.error(0, 0, &b);
                }
            }
        }
        if ok
            && (fd == -1 || {
                match fstat_fd(fd) {
                    Ok(st) => {
                        new_stats = st;
                        false
                    }
                    Err(e) => {
                        stat_err = e;
                        true
                    }
                }
            })
        {
            ok = false;
            self.files[idx].errnum = if fd == -1 {
                errno_open(&name)
            } else {
                stat_err
            };
            let en = self.files[idx].errnum;
            if !self.files[idx].tailable {
                if was_tailable {
                    let mut b = b"".to_vec();
                    b.extend_from_slice(&quoteaf(&pretty));
                    b.extend_from_slice(b" has become inaccessible");
                    self.error(0, en, &b);
                }
            } else if prev_errnum != en {
                let q = quotef(&pretty);
                let mut b = Vec::new();
                b.extend_from_slice(&q);
                self.error(0, en, &b);
            }
        }
        if ok && !is_tailable_mode(new_stats.st_mode as u32) {
            ok = false;
            self.files[idx].errnum = -1;
            self.files[idx].tailable = false;
            self.files[idx].ignore = !(self.reopen_inaccessible_files && self.follow_mode == 1);
            if was_tailable || prev_errnum != -1 {
                let mut b = Vec::new();
                b.extend_from_slice(&quoteaf(&pretty));
                b.extend_from_slice(b" has been replaced with an untailable file");
                if self.files[idx].ignore {
                    b.extend_from_slice(b"; giving up on this name");
                }
                self.error(0, 0, &b);
            }
        }
        if ok {
            let remote = fremote(&self.prog, fd, &pretty);
            self.files[idx].remote = remote;
            if remote && !self.disable_inotify {
                ok = false;
                self.files[idx].errnum = -1;
                self.files[idx].ignore = true;
                self.files[idx].remote = true;
                let mut b = Vec::new();
                b.extend_from_slice(&quoteaf(&pretty));
                b.extend_from_slice(b" has been replaced with an untailable remote file");
                self.error(0, 0, &b);
            } else {
                self.files[idx].errnum = 0;
            }
        }

        let mut new_file = false;
        if !ok {
            self.close_fd(fd, &pretty);
            let oldfd = self.files[idx].fd;
            self.close_fd(oldfd, &pretty);
            self.files[idx].fd = -1;
        } else if prev_errnum != 0 && prev_errnum != libc::ENOENT {
            new_file = true;
            let mut b = Vec::new();
            b.extend_from_slice(&quoteaf(&pretty));
            b.extend_from_slice(b" has become accessible");
            self.error(0, 0, &b);
        } else if self.files[idx].fd == -1 {
            new_file = true;
            let mut b = Vec::new();
            b.extend_from_slice(&quoteaf(&pretty));
            b.extend_from_slice(b" has appeared;  following new file");
            self.error(0, 0, &b);
        } else if self.files[idx].ino != new_stats.st_ino as u64
            || self.files[idx].dev != new_stats.st_dev as u64
        {
            new_file = true;
            let mut b = Vec::new();
            b.extend_from_slice(&quoteaf(&pretty));
            b.extend_from_slice(b" has been replaced;  following new file");
            self.error(0, 0, &b);
            let oldfd = self.files[idx].fd;
            self.close_fd(oldfd, &pretty);
        } else {
            self.close_fd(fd, &pretty);
        }

        if new_file {
            self.record_open_fd(
                idx,
                fd,
                0,
                &new_stats,
                if is_stdin { -1 } else { blocking as i32 },
            );
            if (new_stats.st_mode & libc::S_IFMT) == libc::S_IFREG {
                xlseek(&self.prog, fd, 0, libc::SEEK_SET, &pretty);
            }
        }
    }
}

fn errno_open(path: &[u8]) -> i32 {
    let _ = path;
    errno()
}

impl Tail {
    /// check_fspec: output new data for FSPEC (inotify path).
    fn check_fspec(&mut self, idx: usize, prev_fspec: &mut Option<usize>) {
        if self.files[idx].fd == -1 {
            return;
        }
        let name = pretty_name(&self.files[idx]);
        let fd = self.files[idx].fd;
        let stats = match fstat_fd(fd) {
            Ok(s) => s,
            Err(e) => {
                self.files[idx].errnum = e;
                self.close_fd(fd, &name);
                self.files[idx].fd = -1;
                return;
            }
        };
        // truncation heuristic
        if (self.files[idx].mode & libc::S_IFMT) == libc::S_IFREG
            && stats.st_size < self.files[idx].size
        {
            let mut b = b"".to_vec();
            b.extend_from_slice(&quotef(&name));
            b.extend_from_slice(b": file truncated");
            self.error(0, 0, &b);
            xlseek(&self.prog, fd, 0, libc::SEEK_SET, &name);
            self.files[idx].size = 0;
        } else if (self.files[idx].mode & libc::S_IFMT) == libc::S_IFREG
            && stats.st_size == self.files[idx].size
            && timespec_cmp(
                self.files[idx].mtime_sec,
                self.files[idx].mtime_nsec,
                stats.st_mtime,
                stats.st_mtime_nsec,
            ) == 0
        {
            return;
        }
        let want_header = self.print_headers && *prev_fspec != Some(idx);
        let read_pos = 0u64;
        let bytes_read = self.dump_remainder(want_header, &name, fd, COPY_TO_EOF);
        self.files[idx].size += bytes_read as i64;
        if bytes_read != 0 {
            *prev_fspec = Some(idx);
            if let Err(e) = out_flush_res() {
                LAST_WRITE_ERR.with(|c| c.set(e));
                let mut b = self.prog.clone();
                b.extend_from_slice(b": write error: ");
                b.extend_from_slice(&errno_str(e));
                b.push(b'\n');
                stderr_write(&b);
                xexit(1);
            }
        }
        let _ = read_pos;
    }

    /// tail_forever: polling loop.
    fn tail_forever(&mut self, sleep_interval: f64) {
        let n_files = self.files.len();
        let blocking = self.pid == 0
            && self.follow_mode == 2
            && n_files == 1
            && self.files[0].fd != -1
            && (self.files[0].mode & libc::S_IFMT) != libc::S_IFREG;
        let mut last = n_files - 1;
        let mut writer_is_dead = false;

        loop {
            let mut any_input = false;
            for i in 0..n_files {
                if self.files[i].ignore {
                    continue;
                }
                if self.files[i].fd < 0 {
                    self.recheck(i, blocking);
                    continue;
                }
                let fd = self.files[i].fd;
                let name = pretty_name(&self.files[i]);
                let mode = self.files[i].mode;

                if self.files[i].blocking != blocking as i32 {
                    let old_flags = fcntl_get(fd);
                    let new_flags = old_flags | if blocking { 0 } else { libc::O_NONBLOCK };
                    if old_flags < 0 || (new_flags != old_flags && fcntl_setfl(fd, new_flags) == -1)
                    {
                        let e = errno();
                        if !((self.files[i].mode & libc::S_IFMT) == libc::S_IFREG
                            && e == libc::EPERM)
                        {
                            let q = quotef(&name);
                            let mut b = q;
                            b.extend_from_slice(b": cannot change nonblocking mode");
                            error_msg(&self.prog, 1, e, &b);
                        }
                    } else {
                        self.files[i].blocking = blocking as i32;
                    }
                }

                let mut read_unchanged = false;
                let mut stats_size: i64 = 0;
                if self.files[i].blocking == 0 {
                    let stats = match fstat_fd(fd) {
                        Ok(s) => s,
                        Err(e) => {
                            self.files[i].fd = -1;
                            self.files[i].errnum = e;
                            let q = quotef(&name);
                            let mut b = Vec::new();
                            b.extend_from_slice(&q);
                            self.error(0, e, &b);
                            // SAFETY: close, ignore failure.
                            unsafe {
                                libc::close(fd);
                            }
                            continue;
                        }
                    };
                    stats_size = stats.st_size;
                    if self.files[i].mode == stats.st_mode as u32
                        && ((stats.st_mode & libc::S_IFMT) != libc::S_IFREG
                            || self.files[i].size == stats.st_size)
                        && timespec_cmp(
                            self.files[i].mtime_sec,
                            self.files[i].mtime_nsec,
                            stats.st_mtime as i64,
                            stats.st_mtime_nsec as i64,
                        ) == 0
                    {
                        let n = self.files[i].n_unchanged_stats;
                        self.files[i].n_unchanged_stats += 1;
                        if self.max_n_unchanged_stats <= n && self.follow_mode == 1 {
                            self.recheck(i, self.files[i].blocking != 0);
                            self.files[i].n_unchanged_stats = 0;
                        }
                        if fd != self.files[i].fd
                            || (stats.st_mode & libc::S_IFMT) == libc::S_IFREG
                            || 1 < n_files
                        {
                            continue;
                        }
                        read_unchanged = true;
                    }
                    self.files[i].mtime_sec = stats.st_mtime as i64;
                    self.files[i].mtime_nsec = stats.st_mtime_nsec as i64;
                    self.files[i].mode = stats.st_mode as u32;
                    if !read_unchanged {
                        self.files[i].n_unchanged_stats = 0;
                    }
                    if (mode & libc::S_IFMT) == libc::S_IFREG && stats.st_size < self.files[i].size
                    {
                        let q = quotef(&name);
                        let mut b = Vec::new();
                        b.extend_from_slice(&q);
                        b.extend_from_slice(b": file truncated");
                        self.error(0, 0, &b);
                        xlseek(&self.prog, fd, 0, libc::SEEK_SET, &name);
                        self.files[i].size = 0;
                    }
                    if i != last {
                        if self.print_headers {
                            self.write_header(&name);
                        }
                        last = i;
                    }
                }

                let bytes_to_read: u64 = if self.files[i].blocking != 0 {
                    COPY_A_BUFFER
                } else if (mode & libc::S_IFMT) == libc::S_IFREG && self.files[i].remote {
                    (stats_size - self.files[i].size) as u64
                } else {
                    COPY_TO_EOF
                };
                let bytes_read = self.dump_remainder(false, &name, fd, bytes_to_read);
                if read_unchanged && bytes_read != 0 {
                    self.files[i].n_unchanged_stats = 0;
                }
                any_input |= bytes_read != 0;
                self.files[i].size += bytes_read as i64;
            }

            if !any_live_files(self) {
                let mut m = self.prog.clone();
                m.extend_from_slice(b": no files remaining\n");
                stderr_write(&m);
                break;
            }

            if !any_input || blocking {
                if let Err(e) = out_flush_res() {
                    LAST_WRITE_ERR.with(|c| c.set(e));
                    let mut b = self.prog.clone();
                    b.extend_from_slice(b": write error: ");
                    b.extend_from_slice(&errno_str(e));
                    b.push(b'\n');
                    stderr_write(&b);
                    xexit(1);
                }
            }

            if self.monitor_output && stdout_broken() {
                die_pipe(&self.prog);
            }

            if !any_input {
                if writer_is_dead {
                    break;
                }
                writer_is_dead = self.pid != 0 && kill0(self.pid) != 0 && errno() != libc::EPERM;
                if !writer_is_dead && xnanosleep(sleep_interval) != 0 {
                    let e = errno();
                    error_msg(&self.prog, 1, e, b"cannot read realtime clock");
                }
            }
        }
    }
}

// ---- inotify follow -----------------------------------------------

fn any_remote_file(t: &Tail) -> bool {
    t.files.iter().any(|f| f.fd >= 0 && f.remote)
}

fn any_non_remote_file(t: &Tail) -> bool {
    t.files.iter().any(|f| f.fd >= 0 && !f.remote)
}

fn any_symlinks(t: &Tail) -> bool {
    t.files.iter().any(|f| {
        stat_path(&f.name, false)
            .map(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFLNK)
            .unwrap_or(false)
    })
}

fn any_non_regular_fifo(t: &Tail) -> bool {
    t.files.iter().any(|f| {
        f.fd >= 0
            && (f.mode & libc::S_IFMT) != libc::S_IFREG
            && (f.mode & libc::S_IFMT) != libc::S_IFIFO
    })
}

fn tailable_stdin(t: &Tail) -> bool {
    t.files.iter().any(|f| !f.ignore && f.name == b"-")
}

/// inotify_add_watch wrapper; returns wd or -1 with errno preserved.
fn inotify_add_watch(wd: i32, path: &[u8], mask: u32) -> i32 {
    let p = cstr(path);
    // SAFETY: inotify_add_watch.
    unsafe { libc::inotify_add_watch(wd, p.as_ptr() as *const _, mask as _) }
}

fn inotify_rm_watch(wd: i32, watch: i32) -> i32 {
    // SAFETY: inotify_rm_watch.
    unsafe { libc::inotify_rm_watch(wd, watch) }
}

impl Tail {
    /// tail_forever_inotify: event-driven follow. Returns () — caller
    /// reverts to polling on return (GNU returns void).
    fn tail_forever_inotify(&mut self, wd: i32, sleep_interval: f64) {
        let n_files = self.files.len();
        let mut max_realloc: i32 = 3;
        // wd -> file index
        let mut wd_to_name: std::collections::HashMap<i32, usize> =
            std::collections::HashMap::new();

        let inotify_wd_mask: u32 = libc::IN_MODIFY
            | if self.follow_mode == 1 {
                libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF
            } else {
                0
            };

        let mut found_watchable_file = false;
        let mut tailed_but_unwatchable = false;
        let mut found_unwatchable_dir = false;
        let mut no_inotify_resources = false;
        let mut writer_is_dead = false;
        let mut prev_fspec: Option<usize> = Some(n_files - 1);
        let mut evlen = 0usize;
        let mut evbuf_off = 0usize;
        let mut len = 0usize;
        let mut evbuf: Vec<u8>;

        for i in 0..n_files {
            if self.files[i].ignore {
                continue;
            }
            let fnlen = self.files[i].name.len();
            if evlen < fnlen {
                evlen = fnlen;
            }
            self.files[i].wd = -1;
            if self.follow_mode == 1 {
                let name = self.files[i].name.clone();
                let dirlen = dir_len(&name);
                self.files[i].basename_start = last_component(&name);
                let prev = name.get(dirlen).copied().unwrap_or(0);
                let dirpath: Vec<u8> = if dirlen > 0 {
                    name[..dirlen].to_vec()
                } else {
                    b".".to_vec()
                };
                let pwd = inotify_add_watch(
                    wd,
                    &dirpath,
                    libc::IN_CREATE
                        | libc::IN_DELETE
                        | libc::IN_MOVED_TO
                        | libc::IN_ATTRIB
                        | libc::IN_DELETE_SELF,
                );
                self.files[i].parent_wd = pwd;
                let _ = prev;
                if pwd < 0 {
                    let e = errno();
                    if e != libc::ENOSPC {
                        let q = quoteaf(&self.files[i].name);
                        let mut b = b"cannot watch parent directory of ".to_vec();
                        b.extend_from_slice(&q);
                        self.error(0, e, &b);
                    } else {
                        error_msg(&self.prog, 0, 0, b"inotify resources exhausted");
                    }
                    found_unwatchable_dir = true;
                    break;
                }
            }
            let w = inotify_add_watch(wd, &self.files[i].name, inotify_wd_mask);
            self.files[i].wd = w;
            if w < 0 {
                if self.files[i].fd != -1 {
                    tailed_but_unwatchable = true;
                }
                let e = errno();
                if e == libc::ENOSPC || e == libc::ENOMEM {
                    no_inotify_resources = true;
                    error_msg(&self.prog, 0, 0, b"inotify resources exhausted");
                    break;
                } else if e != self.files[i].errnum {
                    let q = quoteaf(&self.files[i].name);
                    let mut b = b"cannot watch ".to_vec();
                    b.extend_from_slice(&q);
                    self.error(0, e, &b);
                }
                continue;
            }
            wd_to_name.insert(w, i);
            found_watchable_file = true;
        }

        if no_inotify_resources
            || found_unwatchable_dir
            || (self.follow_mode == 2 && tailed_but_unwatchable)
        {
            return;
        }
        if self.follow_mode == 2 && !found_watchable_file {
            xexit(1);
        }

        // Check files again for changes since last tail.
        for i in 0..n_files {
            if self.files[i].ignore {
                continue;
            }
            if self.follow_mode == 1 {
                self.recheck(i, false);
            } else if self.files[i].fd != -1 {
                if let Ok(stats) = stat_path(&self.files[i].name, true) {
                    if self.files[i].dev != stats.st_dev || self.files[i].ino != stats.st_ino {
                        let pretty = pretty_name(&self.files[i]);
                        let q = quoteaf(&pretty);
                        let mut b = Vec::new();
                        b.extend_from_slice(&q);
                        b.extend_from_slice(b" was replaced");
                        let e = errno();
                        self.error(0, e, &b);
                        return;
                    }
                }
            }
            self.check_fspec(i, &mut prev_fspec);
        }

        evlen += std::mem::size_of::<libc::inotify_event>() + 1;
        evbuf = vec![0u8; evlen];

        loop {
            if self.follow_mode == 1 && !self.reopen_inaccessible_files && wd_to_name.is_empty() {
                error_msg(&self.prog, 1, 0, b"no files remaining");
            }
            if len <= evbuf_off {
                // poll for inotify events (+ stdout when monitoring)
                let mut file_change;
                loop {
                    let mut delay: i32 = -1;
                    if self.pid != 0 {
                        if writer_is_dead {
                            xexit(0);
                        }
                        writer_is_dead = kill0(self.pid) != 0 && errno() != libc::EPERM;
                        if writer_is_dead || sleep_interval <= 0.0 {
                            delay = 0;
                        } else if sleep_interval < (i32::MAX / 1000 - 1) as f64 {
                            let ddelay = sleep_interval * 1000.0;
                            delay = ddelay as i32;
                            if (delay as f64) < ddelay {
                                delay += 1;
                            }
                        }
                    }
                    let mut pfd = [
                        libc::pollfd {
                            fd: wd,
                            events: libc::POLLIN,
                            revents: 0,
                        },
                        libc::pollfd {
                            fd: libc::STDOUT_FILENO,
                            events: 0,
                            revents: 0,
                        },
                    ];
                    let nfds = if self.monitor_output { 2 } else { 1 };
                    // SAFETY: poll on stack array.
                    file_change = unsafe { libc::poll(pfd.as_mut_ptr(), nfds, delay) };
                    PFD1_REVENTS.with(|c| c.set(if nfds > 1 { pfd[1].revents as i32 } else { 0 }));
                    if file_change != 0 {
                        break;
                    }
                }
                if file_change < 0 {
                    let e = errno();
                    error_msg(
                        &self.prog,
                        1,
                        e,
                        b"error waiting for inotify and output events",
                    );
                }
                if PFD1_REVENTS.with(|c| c.get()) != 0 {
                    die_pipe(&self.prog);
                }
                // safe_read inotify
                let r = safe_read(wd, &mut evbuf[..]);
                len = if r < 0 { usize::MAX } else { r as usize };
                evbuf_off = 0;
                if (len == 0 || (r < 0 && errno() == libc::EINVAL)) && max_realloc > 0 {
                    max_realloc -= 1;
                    len = 0;
                    evlen *= 2;
                    evbuf = vec![0u8; evlen];
                    continue;
                }
                if len == 0 || r < 0 {
                    let e = if r < 0 { errno() } else { 0 };
                    error_msg(&self.prog, 1, e, b"error reading inotify event");
                }
            }

            // parse one event
            let ev_off = evbuf_off;
            if ev_off + 16 > evbuf.len() {
                break;
            }
            let ev_wd = i32::from_ne_bytes(evbuf[ev_off..ev_off + 4].try_into().unwrap());
            let ev_mask = u32::from_ne_bytes(evbuf[ev_off + 4..ev_off + 8].try_into().unwrap());
            let ev_len =
                u32::from_ne_bytes(evbuf[ev_off + 12..ev_off + 16].try_into().unwrap()) as usize;
            evbuf_off += 16 + ev_len;

            // directory deleted (name len 0)
            if (ev_mask & libc::IN_DELETE_SELF) != 0 && ev_len == 0 {
                for i in 0..n_files {
                    if ev_wd == self.files[i].parent_wd {
                        error_msg(
                            &self.prog,
                            0,
                            0,
                            b"directory containing watched file was removed",
                        );
                        return;
                    }
                }
            }

            let fspec_idx: Option<usize> = if ev_len != 0 {
                // name event on watched directory
                let name_start = ev_off + 16;
                let name_bytes = &evbuf[name_start..(name_start + ev_len).min(evbuf.len())];
                let ev_name = match name_bytes.iter().position(|&b| b == 0) {
                    Some(p) => &name_bytes[..p],
                    None => name_bytes,
                };
                let mut j = n_files;
                for k in 0..n_files {
                    if self.files[k].parent_wd == ev_wd
                        && self.files[k].name[self.files[k].basename_start..] == *ev_name
                    {
                        j = k;
                        break;
                    }
                }
                if j == n_files {
                    continue;
                }
                let deleting = (ev_mask & libc::IN_DELETE) != 0;
                let mut new_wd = -1;
                if !deleting {
                    new_wd = inotify_add_watch(wd, &self.files[j].name, inotify_wd_mask);
                }
                if !deleting && new_wd < 0 {
                    let e = errno();
                    if e == libc::ENOSPC || e == libc::ENOMEM {
                        error_msg(&self.prog, 0, 0, b"inotify resources exhausted");
                        return;
                    } else {
                        let q = quoteaf(&self.files[j].name);
                        let mut b = b"cannot watch ".to_vec();
                        b.extend_from_slice(&q);
                        self.error(0, e, &b);
                    }
                }
                let new_watch = !deleting && (self.files[j].wd < 0 || new_wd != self.files[j].wd);
                if new_watch {
                    if self.files[j].wd >= 0 {
                        inotify_rm_watch(wd, self.files[j].wd);
                        wd_to_name.remove(&self.files[j].wd);
                    }
                    self.files[j].wd = new_wd;
                    if new_wd == -1 {
                        continue;
                    }
                    // remove any existing entry with the new wd (moved file)
                    if let Some(prev_idx) = wd_to_name.remove(&new_wd) {
                        if prev_idx != j {
                            if self.follow_mode == 1 {
                                self.recheck(prev_idx, false);
                            }
                            self.files[prev_idx].wd = -1;
                            let pretty = pretty_name(&self.files[prev_idx]);
                            let oldfd = self.files[prev_idx].fd;
                            self.close_fd(oldfd, &pretty);
                        }
                    }
                    wd_to_name.insert(new_wd, j);
                }
                if self.follow_mode == 1 {
                    self.recheck(j, false);
                }
                Some(j)
            } else {
                wd_to_name.get(&ev_wd).copied()
            };

            let fspec = match fspec_idx {
                Some(i) => i,
                None => continue,
            };

            if (ev_mask
                & (libc::IN_ATTRIB | libc::IN_DELETE | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF))
                != 0
            {
                if (ev_mask & libc::IN_DELETE_SELF) != 0 {
                    inotify_rm_watch(wd, self.files[fspec].wd);
                    wd_to_name.remove(&self.files[fspec].wd);
                }
                self.recheck(fspec, false);
                continue;
            }
            self.check_fspec(fspec, &mut prev_fspec);
        }
    }
}

thread_local! {
    static PFD1_REVENTS: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
}

// ---- argument parsing ----------------------------------------------

/// xdectoumax: parse decimal with suffixes; on error print
/// "err: 'arg'" and exit (err_exit=EXIT_FAILURE for tail).
fn xdectoumax(prog: &[u8], n_str: &[u8], min: u64, max: u64, suffixes: &[u8], err: &[u8]) -> u64 {
    let (tnum, e, _end) = xstrtoumax_ptr(n_str, suffixes);
    let mut errno_val = 0i32;
    let mut failed = false;
    if e == LOK {
        if tnum < min || tnum > max {
            failed = true;
            // tnum > INT_MAX/2 → EOVERFLOW else ERANGE (unsigned: only
            // the >INT_MAX/2 check applies per __xnumtoint)
            errno_val = if tnum > (i32::MAX / 2) as u64 {
                libc::EOVERFLOW
            } else {
                libc::ERANGE
            };
        }
    } else {
        failed = true;
        // __xnumtoint: errno=EOVERFLOW only for pure LONGINT_OVERFLOW;
        // INVALID_SUFFIX_CHAR_WITH_OVERFLOW and others leave errno 0.
        errno_val = if e == LOVER { libc::EOVERFLOW } else { 0 };
    }
    if failed {
        let q = quote_locale(n_str);
        let mut m = prog.to_vec();
        m.extend_from_slice(b": ");
        m.extend_from_slice(err);
        m.extend_from_slice(b": ");
        m.extend_from_slice(&q);
        if errno_val != 0 {
            m.extend_from_slice(b": ");
            m.extend_from_slice(&errno_str(errno_val));
        }
        m.push(b'\n');
        stderr_write(&m);
        xexit(1);
    }
    tnum
}

/// xstrtod: strtod full-string parse. Returns Some(value) on success.
fn xstrtod(s: &[u8]) -> Option<f64> {
    let mut v = cstr(s);
    let mut end: *mut libc::c_char = std::ptr::null_mut();
    // SAFETY: strtod on NUL-terminated buffer.
    let r = unsafe { libc::strtod(v.as_mut_ptr() as *mut _, &mut end) };
    if end == v.as_ptr() as *mut libc::c_char {
        return None;
    }
    // trailing junk → invalid
    let off = unsafe { end.offset_from(v.as_ptr() as *mut libc::c_char) } as usize;
    if off != v.len() - 1 {
        return None;
    }
    Some(r)
}

/// argmatch for --follow={name|descriptor}.
/// Returns follow_mode value (1=name, 2=descriptor) or exits.
fn argmatch_follow(prog: &[u8], arg: &[u8]) -> i32 {
    const NAMES: [&[u8]; 2] = [b"descriptor", b"name"];
    const VALS: [i32; 2] = [2, 1];
    // exact match
    for (i, n) in NAMES.iter().enumerate() {
        if *n == arg {
            return VALS[i];
        }
    }
    // unique prefix
    let mut found: Option<usize> = None;
    let mut ambig = false;
    for (i, n) in NAMES.iter().enumerate() {
        if n.len() >= arg.len() && &n[..arg.len()] == arg {
            if found.is_some() {
                ambig = true;
            } else {
                found = Some(i);
            }
        }
    }
    if ambig || (found.is_none() && !arg.is_empty()) || (arg.is_empty() && found.is_none()) {
        // empty arg matches all → ambiguous; no match → invalid
    }
    if ambig || arg.is_empty() {
        argmatch_die(prog, b"ambiguous argument", arg);
    }
    match found {
        Some(i) => VALS[i],
        None => argmatch_die(prog, b"invalid argument", arg),
    }
}

fn argmatch_die(prog: &[u8], kind: &[u8], arg: &[u8]) -> ! {
    let q = quote_locale(arg);
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(kind);
    m.extend_from_slice(b" ");
    m.extend_from_slice(&q);
    m.extend_from_slice(b" for ");
    m.extend_from_slice(&quote_locale(b"--follow"));
    m.push(b'\n');
    m.extend_from_slice(b"Valid arguments are:\n");
    m.extend_from_slice(b"  - ");
    m.extend_from_slice(&quote_locale(b"descriptor"));
    m.push(b'\n');
    m.extend_from_slice(b"  - ");
    m.extend_from_slice(&quote_locale(b"name"));
    m.push(b'\n');
    m.extend_from_slice(b"Try '");
    m.extend_from_slice(prog);
    m.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&m);
    xexit(1);
}

static LONGOPTS: &[LongOpt] = &[
    LongOpt {
        name: b"bytes",
        has_arg: 1,
        val: b'c' as i32,
    },
    LongOpt {
        name: b"follow",
        has_arg: 2,
        val: 260,
    }, // LONG_FOLLOW_OPTION
    LongOpt {
        name: b"lines",
        has_arg: 1,
        val: b'n' as i32,
    },
    LongOpt {
        name: b"max-unchanged-stats",
        has_arg: 1,
        val: 257,
    },
    LongOpt {
        name: b"-disable-inotify",
        has_arg: 0,
        val: 261,
    },
    LongOpt {
        name: b"pid",
        has_arg: 1,
        val: 258,
    },
    LongOpt {
        name: b"-presume-input-pipe",
        has_arg: 0,
        val: 259,
    },
    LongOpt {
        name: b"quiet",
        has_arg: 0,
        val: b'q' as i32,
    },
    LongOpt {
        name: b"retry",
        has_arg: 0,
        val: 256,
    }, // RETRY_OPTION
    LongOpt {
        name: b"silent",
        has_arg: 0,
        val: b'q' as i32,
    },
    LongOpt {
        name: b"sleep-interval",
        has_arg: 1,
        val: b's' as i32,
    },
    LongOpt {
        name: b"verbose",
        has_arg: 0,
        val: b'v' as i32,
    },
    LongOpt {
        name: b"zero-terminated",
        has_arg: 0,
        val: b'z' as i32,
    },
    LongOpt {
        name: b"help",
        has_arg: 0,
        val: GETOPT_HELP_CHAR,
    },
    LongOpt {
        name: b"version",
        has_arg: 0,
        val: GETOPT_VERSION_CHAR,
    },
];

const RETRY_OPTION: i32 = 256;
const MAX_UNCHANGED_STATS_OPTION: i32 = 257;
const PID_OPTION: i32 = 258;
const PRESUME_INPUT_PIPE_OPTION: i32 = 259;
const LONG_FOLLOW_OPTION: i32 = 260;
const DISABLE_INOTIFY_OPTION: i32 = 261;

/// parse_obsolete_option: returns true if argv[1] was an obsolete
/// option (consumed). Modifies n_units/from_start/count_lines/forever.
fn parse_obsolete_option(
    argv: &[Vec<u8>],
    n_units: &mut u64,
    from_start: &mut bool,
    count_lines: &mut bool,
    forever: &mut bool,
) -> bool {
    let argc = argv.len();
    if !(argc == 2
        || (argc == 3 && !(argv[2].first() == Some(&b'-') && argv[2].len() > 1))
        || ((3..=4).contains(&argc) && argv[2] == b"--"))
    {
        return false;
    }
    // posix2_version() = 200809 → obsolete_usage=false, traditional=true
    let p = &argv[1];
    if p.is_empty() {
        return false;
    }
    let mut i = 1usize; // past first char

    let mut t_count_lines = true;
    let mut t_forever = false;
    let t_from_start = match p[0] {
        b'+' => true,
        b'-' => {
            // !obsolete_usage && !p[p[0]=='c'] → reject when the
            // relevant next char is NUL
            let idx = if i < p.len() && p[i] == b'c' {
                i + 1
            } else {
                i
            };
            let ch = if idx < p.len() { p[idx] } else { 0 };
            if ch == 0 {
                return false;
            }
            false
        }
        _ => return false,
    };
    let n_start = i;
    while i < p.len() && p[i].is_ascii_digit() {
        i += 1;
    }
    let n_end = i;
    // suffix letter
    if i < p.len() {
        match p[i] {
            b'b' => {
                // default_count *= 512 handled via flag below
                i += 1;
                // fallthrough semantics: 'b' also implies bytes mode
                t_count_lines = false;
            }
            b'c' => {
                t_count_lines = false;
                i += 1;
            }
            b'l' => {
                i += 1;
            }
            _ => {}
        }
    }
    // 'b' fallthrough also sets count_lines=false — but only when 'b'
    // matched; the C switch falls through b→c→l consuming ONE letter.
    // Our match consumed one letter; 'b' set t_count_lines=false ✓.
    if i < p.len() && p[i] == b'f' {
        t_forever = true;
        i += 1;
    }
    if i < p.len() {
        return false;
    }
    // default_count: 10 lines; 'b' → *512 bytes
    let had_b = n_end < p.len() && {
        // recompute: was the consumed suffix letter 'b'?
        // We consumed it already; check char at position after digits
        // that equals 'b' — but 'c'/'l' paths also possible. Track via
        // re-scan:
        let j = n_end;
        j < p.len() && p[j] == b'b'
    };
    let default_count: u64 = if had_b { 10 * 512 } else { 10 };
    if n_start == n_end {
        *n_units = default_count;
    } else {
        // n_string is NUL-terminated in C — it extends to the end of
        // argv[1], so a trailing 'b' suffix is consumed by xstrtoumax.
        let nstr = &p[n_start..];
        let (v, e, _) = xstrtoumax_ptr(nstr, b"b");
        if e & !LSFX != LOK {
            let q = quote_locale(&argv[1]);
            let mut m = argv0_of(argv).to_vec();
            m.extend_from_slice(b": invalid number: ");
            m.extend_from_slice(&q);
            if e & LOVER != 0 {
                m.extend_from_slice(b": ");
                m.extend_from_slice(&errno_str(libc::ERANGE));
            }
            m.push(b'\n');
            stderr_write(&m);
            xexit(1);
        }
        *n_units = v;
    }
    *from_start = t_from_start;
    *count_lines = t_count_lines;
    *forever = t_forever;
    true
}

fn argv0_of(argv: &[Vec<u8>]) -> Vec<u8> {
    argv.first().cloned().unwrap_or_else(|| b"tail".to_vec())
}

// ---- help / version -----------------------------------------------

const HELP_TAIL: &[u8] = b"Usage: %s [OPTION]... [FILE]...
Print the last 10 lines of each FILE to standard output.
With more than one FILE, precede each with a header giving the file name.

With no FILE, or when FILE is -, read standard input.

Mandatory arguments to long options are mandatory for short options too.
  -c, --bytes=[+]NUM       output the last NUM bytes; or use -c +NUM to
                             output starting with byte NUM of each file
  -f, --follow[={name|descriptor}]
                           output appended data as the file grows;
                             an absent option argument means 'descriptor'
  -F                       same as --follow=name --retry
  -n, --lines=[+]NUM       output the last NUM lines, instead of the last 10;
                             or use -n +NUM to skip NUM-1 lines at the start
      --max-unchanged-stats=N
                           with --follow=name, reopen a FILE which has not
                             changed size after N (default 5) iterations
                             to see if it has been unlinked or renamed
                             (this is the usual case of rotated log files);
                             with inotify, this option is rarely useful
      --pid=PID            with -f, terminate after process ID, PID dies
  -q, --quiet, --silent    never output headers giving file names
      --retry              keep trying to open a file if it is inaccessible
  -s, --sleep-interval=N   with -f, sleep for approximately N seconds
                             (default 1.0) between iterations;
                             with inotify and --pid=P, check process P at
                             least once every N seconds
  -v, --verbose            always output headers giving file names
  -z, --zero-terminated    line delimiter is NUL, not newline
      --help        display this help and exit
      --version     output version information and exit

NUM may have a multiplier suffix:
b 512, kB 1000, K 1024, MB 1000*1000, M 1024*1024,
GB 1000*1000*1000, G 1024*1024*1024, and so on for T, P, E, Z, Y, R, Q.
Binary prefixes can be used, too: KiB=K, MiB=M, and so on.

With --follow (-f), tail defaults to following the file descriptor, which
means that even if a tail'ed file is renamed, tail will continue to track
its end.  This default behavior is not desirable when you really want to
track the actual name of the file, not the file descriptor (e.g., log
rotation).  Use --follow=name in that case.  That causes tail to track the
named file in a way that accommodates renaming, removal and creation.

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/tail>
or available locally via: info '(coreutils) tail invocation'
";

const VERSION_TAIL: &[u8] = b"tail (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Paul Rubin, David MacKenzie, Ian Lance Taylor,\n\
and Jim Meyering.\n";

/// tail_run: full driver. `argv` includes argv[0]. Returns exit code.
pub fn tail_run(argv: &[Vec<u8>]) -> i32 {
    let argv0 = argv0_of(argv);
    set_tail_prog(&argv0);
    // setlocale(LC_ALL, "") like initialize_main — needed for locale quotes.
    // SAFETY: setlocale.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        // SIGPIPE default disposition like GNU (Rust ignores it).
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let mut t = Tail::new(argv0.clone());
    let mut n_units: u64 = DEFAULT_N_LINES;
    let mut from_start = false;
    let mut count_lines = true;
    let mut forever = false;
    let mut header_mode = 0i32; // 0 multiple_files, 1 always, 2 never
    let mut sleep_interval = 1.0f64;

    // obsolete option form (consumes argv[1])
    let args_all: Vec<Vec<u8>> = argv.to_vec();
    let obsolete = parse_obsolete_option(
        &args_all,
        &mut n_units,
        &mut from_start,
        &mut count_lines,
        &mut forever,
    );
    let opt_args: &[Vec<u8>] = if obsolete { &argv[2..] } else { &argv[1..] };
    // note: parse_obsolete_option reads argv[1]; when it returns true the
    // remaining args start at index 2.

    let mut g = GOpt::new(
        opt_args,
        posixly_correct(),
        LONGOPTS,
        b"c:n:fFqs:vz0123456789",
    );
    loop {
        match g.step(opt_args, &argv0) {
            Err(()) => usage_fail(&argv0),
            Ok(GStep::Done) => break,
            Ok(GStep::Opt(o)) => {
                let c = o.c;
                match c {
                    GETOPT_HELP_CHAR => {
                        let mut out = Vec::new();
                        let h = HELP_TAIL;
                        let mut idx = 0;
                        while idx < h.len() {
                            if h[idx] == b'%' && idx + 1 < h.len() && h[idx + 1] == b's' {
                                out.extend_from_slice(&argv0);
                                idx += 2;
                            } else {
                                out.push(h[idx]);
                                idx += 1;
                            }
                        }
                        out_write_all(&out);
                        return 0;
                    }
                    GETOPT_VERSION_CHAR => {
                        out_write_all(VERSION_TAIL);
                        return 0;
                    }
                    RETRY_OPTION => {
                        t.reopen_inaccessible_files = true;
                    }
                    MAX_UNCHANGED_STATS_OPTION => {
                        let a = o.optarg.clone().unwrap_or_default();
                        t.max_n_unchanged_stats = xdectoumax(
                            &argv0,
                            &a,
                            0,
                            u64::MAX,
                            b"",
                            b"invalid maximum number of unchanged stats between opens",
                        );
                    }
                    DISABLE_INOTIFY_OPTION => {
                        t.disable_inotify = true;
                    }
                    PID_OPTION => {
                        let a = o.optarg.clone().unwrap_or_default();
                        t.pid =
                            xdectoumax(&argv0, &a, 0, i32::MAX as u64, b"", b"invalid PID") as i32;
                    }
                    PRESUME_INPUT_PIPE_OPTION => {
                        t.presume_input_pipe = true;
                    }
                    LONG_FOLLOW_OPTION => {
                        forever = true;
                        if let Some(a) = &o.optarg {
                            t.follow_mode = argmatch_follow(&argv0, a);
                        } else {
                            t.follow_mode = 2;
                        }
                    }
                    _ => match c as u8 {
                        b'F' => {
                            forever = true;
                            t.follow_mode = 1;
                            t.reopen_inaccessible_files = true;
                        }
                        b'c' | b'n' => {
                            count_lines = c == b'n' as i32;
                            let mut arg = o.optarg.clone().unwrap_or_default();
                            if arg.first() == Some(&b'+') {
                                from_start = true;
                            } else if arg.first() == Some(&b'-') {
                                arg.remove(0);
                            }
                            t.count_lines = count_lines;
                            n_units = xdectoumax(
                                &argv0,
                                &arg,
                                0,
                                u64::MAX,
                                b"bkKmMGTPEZYRQ0",
                                if count_lines {
                                    b"invalid number of lines"
                                } else {
                                    b"invalid number of bytes"
                                },
                            );
                        }
                        b'f' => {
                            forever = true;
                            t.follow_mode = 2;
                        }
                        b'q' => header_mode = 2,
                        b's' => {
                            let a = o.optarg.clone().unwrap_or_default();
                            match xstrtod(&a) {
                                Some(s) if s >= 0.0 => sleep_interval = s,
                                _ => {
                                    let q = quote_locale(&a);
                                    let mut m = argv0.clone();
                                    m.extend_from_slice(b": invalid number of seconds: ");
                                    m.extend_from_slice(&q);
                                    m.push(b'\n');
                                    stderr_write(&m);
                                    xexit(1);
                                }
                            }
                        }
                        b'v' => header_mode = 1,
                        b'z' => t.line_end = 0,
                        b'0'..=b'9' => {
                            let mut m = argv0.clone();
                            m.extend_from_slice(b": option used in invalid context -- ");
                            m.push(c as u8);
                            m.push(b'\n');
                            stderr_write(&m);
                            xexit(1);
                        }
                        _ => usage_fail(&argv0),
                    },
                }
            }
        }
    }
    t.count_lines = count_lines;

    // warnings after option parsing
    if t.reopen_inaccessible_files {
        if !forever {
            t.reopen_inaccessible_files = false;
            error_msg(
                &argv0,
                0,
                0,
                b"warning: --retry ignored; --retry is useful only when following",
            );
        } else if t.follow_mode == 2 {
            error_msg(
                &argv0,
                0,
                0,
                b"warning: --retry only effective for the initial open",
            );
        }
    }
    if t.pid != 0 && !forever {
        error_msg(
            &argv0,
            0,
            0,
            b"warning: PID ignored; --pid=PID is useful only when following",
        );
    } else if t.pid != 0 && kill0(t.pid) != 0 && errno() == libc::ENOSYS {
        error_msg(
            &argv0,
            0,
            0,
            b"warning: --pid=PID is not supported on this system",
        );
        t.pid = 0;
    }

    if from_start {
        n_units = n_units.saturating_sub(1);
    }

    let operands = g.operands(opt_args);
    let file_args: Vec<Vec<u8>> = if !operands.is_empty() {
        operands.iter().map(|s| s.to_vec()).collect()
    } else {
        vec![b"-".to_vec()]
    };

    let found_hyphen = file_args.iter().any(|f| f == b"-");
    if found_hyphen && t.follow_mode == 1 {
        let q = quoteaf(b"-");
        let mut m = argv0.clone();
        m.extend_from_slice(b": cannot follow ");
        m.extend_from_slice(&q);
        m.extend_from_slice(b" by name\n");
        stderr_write(&m);
        xexit(1);
    }
    if forever && found_hyphen {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let blocking_stdin = t.pid == 0
            && t.follow_mode == 2
            && file_args.len() == 1
            && unsafe { libc::fstat(libc::STDIN_FILENO, &mut st) } == 0
            && (st.st_mode & libc::S_IFMT) != libc::S_IFREG;
        if !blocking_stdin && isatty_fd(libc::STDIN_FILENO) {
            error_msg(
                &argv0,
                0,
                0,
                b"warning: following standard input indefinitely is ineffective",
            );
        }
    }

    if n_units == 0 && !forever && !from_start {
        return 0;
    }

    t.files = file_args.iter().map(|f| FileSpec::new(f.clone())).collect();
    t.from_start = from_start;
    t.forever = forever;
    t.print_headers = header_mode == 1 || (header_mode == 0 && t.files.len() > 1);

    let mut ok = true;
    for i in 0..t.files.len() {
        if !t.tail_file(i, n_units) {
            ok = false;
        }
    }

    if forever {
        // ignore_fifo_and_pipe: mark "-" fifos ignored; returns viable count
        let mut n_viable = 0usize;
        for i in 0..t.files.len() {
            let is_fifo_or_pipe = t.files[i].name == b"-"
                && !t.files[i].ignore
                && t.files[i].fd >= 0
                && (t.files[i].mode & libc::S_IFMT) == libc::S_IFIFO;
            if is_fifo_or_pipe {
                t.files[i].fd = -1;
                t.files[i].ignore = true;
            } else {
                n_viable += 1;
            }
        }
        if n_viable != 0 {
            // monitor output if stdout is fifo/pipe
            let mut out_stat: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstat(libc::STDOUT_FILENO, &mut out_stat) } != 0 {
                let e = errno();
                error_msg(&argv0, 1, e, b"standard output");
            }
            t.monitor_output = (out_stat.st_mode & libc::S_IFMT) == libc::S_IFIFO;

            let use_inotify = !t.disable_inotify
                && !(tailable_stdin(&t)
                    || any_remote_file(&t)
                    || !any_non_remote_file(&t)
                    || any_symlinks(&t)
                    || any_non_regular_fifo(&t)
                    || (!ok && t.follow_mode == 2));
            if use_inotify {
                // SAFETY: inotify_init.
                let wd = unsafe { libc::inotify_init() };
                if wd >= 0 {
                    if let Err(e) = out_flush_res() {
                        LAST_WRITE_ERR.with(|c| c.set(e));
                        let mut b = argv0.clone();
                        b.extend_from_slice(b": write error: ");
                        b.extend_from_slice(&errno_str(e));
                        b.push(b'\n');
                        stderr_write(&b);
                        xexit(1);
                    }
                    t.tail_forever_inotify(wd, sleep_interval);
                    // SAFETY: close.
                    unsafe {
                        libc::close(wd);
                    }
                    error_msg(
                        &argv0,
                        0,
                        0,
                        b"inotify cannot be used, reverting to polling",
                    );
                } else {
                    let e = errno();
                    error_msg(
                        &argv0,
                        0,
                        e,
                        b"inotify cannot be used, reverting to polling",
                    );
                }
            }
            t.disable_inotify = true;
            t.tail_forever(sleep_interval);
        }
    }

    if t.have_read_stdin {
        // SAFETY: close stdin.
        if unsafe { libc::close(libc::STDIN_FILENO) } < 0 {
            let e = errno();
            error_msg(&argv0, 1, e, b"-");
        }
    }
    // final write-error check (close_stdout atexit)
    if let Err(e) = out_flush_res() {
        LAST_WRITE_ERR.with(|c| c.set(e));
        error_msg(&argv0, 1, e, b"write error");
    }
    if ok {
        0
    } else {
        1
    }
}

fn posixly_correct() -> bool {
    std::env::var_os("POSIXLY_CORRECT").is_some()
}
