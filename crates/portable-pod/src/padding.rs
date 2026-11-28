//! The message a padded struct is refused with, built at compile time. Not part of the public API:
//! the derive's expansion reaches it through [`Pod::__PADDING`](crate::Pod), and nothing else
//! should.
//!
//! The derive proves a struct padding-free by one equation, its size against the sum of its field
//! sizes (DESIGN.md §2). When that fails, a list of the fields does not say where the gap is, and
//! finding it by hand means placing every field by `repr(C)`'s rule. So the failing branch hands
//! [`PaddingReport::of`] each field's name, type, size and alignment, all constants, and panics
//! with what it builds: the first gap, the fields on either side of it with their offsets and
//! sizes, and what fills it.
//!
//! Offsets are not read with `offset_of!`: they are placed from the sizes and alignments by the
//! rule the derive requires, each field at the next multiple of its alignment after the one before
//! (DESIGN.md §5.1 measured what `offset_of!` per field costs every build). The rule is what
//! `repr(C)` is, so the offsets are the compiler's.
//!
//! A panic in a constant can format a `&str` but not a number, so the message is written into a
//! fixed buffer by `const fn`s and read back as one `&str`. None of it runs outside const
//! evaluation, and there only on the branch that is already a compile error.

/// How many bytes a report holds, its closing ellipsis included. Past it the message is cut; a type
/// spelled longer than [`MAX_TYPE`] is cut first, so the numbers and the fix survive a long generic
/// type.
const CAPACITY: usize = 2048;

/// The longest a field's type is quoted, its ellipsis included, before it is cut short.
const MAX_TYPE: usize = 160;

/// What marks a cut: a type quoted in part, or a message that ran out of room.
const ELLIPSIS: &str = "\u{2026}";

/// The bytes a message's text may take, keeping room for the ellipsis a cut message ends with.
const BODY: usize = CAPACITY - ELLIPSIS.len();

/// One field as the derive hands it over: its name and type as written, then `size_of` and
/// `align_of` its type.
pub type Field = (&'static str, &'static str, usize, usize);

/// A padding refusal written at compile time. Not part of the public API.
///
/// The derive's expansion starts from the empty one the trait carries
/// (`<() as Pod>::__PADDING`), builds the message with [`of`](Self::of) and panics with
/// [`as_str`](Self::as_str).
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct PaddingReport {
    bytes: [u8; CAPACITY],
    len: usize,
    /// Set once a write did not fit: nothing more is written, and the message ends in an ellipsis.
    cut: bool,
}

/// One field, placed.
#[derive(Clone, Copy)]
struct Placed {
    name: &'static str,
    ty: &'static str,
    offset: usize,
    size: usize,
    align: usize,
}

/// Where the first gap is.
enum Gap {
    /// After field `after` and before the next: `bytes` between the end of the one and the offset
    /// of the other. Never before the first field, which sits at offset 0, a multiple of any
    /// alignment.
    Between { after: usize, bytes: usize },
    /// After the last field (or in a struct with none), up to the struct's size.
    Tail { bytes: usize },
    /// The placement shows none, which `repr(C)` cannot produce for a struct whose size exceeds its
    /// fields' sum. Kept so the report never claims a gap it did not find.
    Unplaced,
}

impl PaddingReport {
    /// The empty report.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            len: 0,
            cut: false,
        }
    }

    /// The sum of the `fields`' sizes: what a padding-free struct's size equals.
    #[must_use]
    pub const fn sum(&self, fields: &[Field]) -> usize {
        let mut sum = 0;
        let mut i = 0;
        while i < fields.len() {
            sum += fields[i].2;
            i += 1;
        }
        sum
    }

    /// The message a struct of `size` bytes and alignment `align` is refused with, when that is more
    /// than the sum of its `fields` (in declaration order): `lead`, which says what has padding and
    /// why that is refused; the sizes; the first gap and the fields on either side of it, with their
    /// offsets and sizes; what fits in it; and `advice`, which says how to change the declaration.
    #[must_use]
    pub const fn of(
        self,
        lead: &str,
        size: usize,
        align: usize,
        fields: &[Field],
        advice: &str,
    ) -> Self {
        let sum = self.sum(fields);
        let padding = size.saturating_sub(sum);

        let mut r = self
            .str(lead)
            .str(" It is ")
            .bytes(size)
            .str(" and its fields sum to ")
            .num(sum)
            .str(". ");

        let (gap, end) = match first_gap(size, fields) {
            Gap::Between { after, bytes } => {
                let before = placed(fields, after);
                let next = placed(fields, after + 1);
                let end = before.offset + before.size;
                r = r
                    .str("The first gap is ")
                    .bytes(bytes)
                    .str(", after ")
                    .field(&before)
                    .str(" (")
                    .bytes(before.size)
                    .str(" at offset ")
                    .num(before.offset)
                    .str(", ending at ")
                    .num(end)
                    .str(") and before ")
                    .field(&next)
                    .str(" (")
                    .bytes(next.size)
                    .str(", ")
                    .num(next.align)
                    .str("-aligned, at offset ")
                    .num(next.offset)
                    .str("). ");
                (bytes, end)
            }
            Gap::Tail { bytes } => {
                let end = size - bytes;
                r = r.str("The gap is ").bytes(bytes).str(" at the end: ");
                r = if fields.is_empty() {
                    r.str("there are no fields, and the size is the struct's ")
                        .num(align)
                        .str("-byte alignment. ")
                } else {
                    let last = placed(fields, fields.len() - 1);
                    r.str("the last field, ")
                        .field(&last)
                        .str(" (")
                        .bytes(last.size)
                        .str(" at offset ")
                        .num(last.offset)
                        .str("), ends at ")
                        .num(end)
                        .str(", and the size is rounded up to a multiple of the struct's ")
                        .num(align)
                        .str("-byte alignment. ")
                };
                (bytes, end)
            }
            Gap::Unplaced => {
                return r
                    .str("No gap shows between the fields' offsets, so this report cannot place it. ")
                    .str(advice)
                    .finish();
            }
        };
        if padding > gap {
            r = r.bytes(padding - gap).str(
                " more of padding follow it, and closing this gap moves the report to the next. ",
            );
        }
        r = r.str("To close it, ");
        if let Some(fits) = alignment_at(end) {
            r = r
                .str("a field at offset ")
                .num(end)
                .str(" can be at most ")
                .num(fits)
                .str("-aligned, and ");
        }
        r.str("`[u8; ")
            .num(gap)
            .str("]` fits exactly. ")
            .str(advice)
            .finish()
    }

    /// The message. Every write keeps it valid UTF-8, cutting a string only at a character boundary.
    #[must_use]
    pub const fn as_str(&self) -> &str {
        let (written, _) = self.bytes.split_at(self.len);
        match core::str::from_utf8(written) {
            Ok(s) => s,
            Err(_) => "the padding report was cut inside a character",
        }
    }

    /// Append `s`, or as much of it as fits in `max` bytes and the room left, cut at a character
    /// boundary. Cut by `max`, it ends in an ellipsis and the message goes on; cut by the room left,
    /// the message ends there.
    const fn push_at_most(mut self, s: &str, max: usize) -> Self {
        if self.cut {
            return self;
        }
        let src = s.as_bytes();
        let room = BODY - self.len;
        if src.len() <= max && src.len() <= room {
            return self.copy(src, src.len());
        }
        if max < room {
            // `take + ELLIPSIS.len() <= max < room`, so the ellipsis fits after it.
            let take = boundary_at_or_before(src, max.saturating_sub(ELLIPSIS.len()));
            return self
                .copy(src, take)
                .copy(ELLIPSIS.as_bytes(), ELLIPSIS.len());
        }
        self = self.copy(src, boundary_at_or_before(src, room));
        self.cut = true;
        self
    }

    const fn copy(mut self, src: &[u8], n: usize) -> Self {
        let mut i = 0;
        while i < n {
            self.bytes[self.len] = src[i];
            self.len += 1;
            i += 1;
        }
        self
    }

    const fn str(self, s: &str) -> Self {
        self.push_at_most(s, usize::MAX)
    }

    const fn num(self, mut n: usize) -> Self {
        let mut digits = [0u8; 20];
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b"0123456789"[n % 10];
            n /= 10;
            if n == 0 {
                break;
            }
        }
        let (_, written) = digits.split_at(i);
        match core::str::from_utf8(written) {
            Ok(s) => self.str(s),
            Err(_) => self,
        }
    }

    /// `n byte` or `n bytes`.
    const fn bytes(self, n: usize) -> Self {
        self.num(n).str(if n == 1 { " byte" } else { " bytes" })
    }

    /// `` `name: ty` ``.
    const fn field(self, f: &Placed) -> Self {
        self.str("`")
            .str(f.name)
            .str(": ")
            .push_at_most(f.ty, MAX_TYPE)
            .str("`")
    }

    /// End a message that was cut with its ellipsis, which [`BODY`] kept room for.
    const fn finish(self) -> Self {
        if self.cut {
            self.copy(ELLIPSIS.as_bytes(), ELLIPSIS.len())
        } else {
            self
        }
    }
}

impl Default for PaddingReport {
    fn default() -> Self {
        Self::new()
    }
}

/// Field `index` placed as `repr(C)` places it: each field at the next multiple of its alignment
/// after the end of the one before.
const fn placed(fields: &[Field], index: usize) -> Placed {
    let mut end: usize = 0;
    let mut i = 0;
    loop {
        let (name, ty, size, align) = fields[i];
        let offset = end.next_multiple_of(align);
        if i == index {
            return Placed {
                name,
                ty,
                offset,
                size,
                align,
            };
        }
        end = offset + size;
        i += 1;
    }
}

/// The first gap, walking the fields in declaration order.
const fn first_gap(size: usize, fields: &[Field]) -> Gap {
    let mut end: usize = 0;
    let mut i = 0;
    while i < fields.len() {
        let (_, _, field_size, align) = fields[i];
        let offset = end.next_multiple_of(align);
        if offset > end {
            return Gap::Between {
                after: i - 1,
                bytes: offset - end,
            };
        }
        end = offset + field_size;
        i += 1;
    }
    if size > end {
        Gap::Tail { bytes: size - end }
    } else {
        Gap::Unplaced
    }
}

/// The longest prefix of `src` no longer than `n` bytes that ends at a character boundary: `n`,
/// backed off past any UTF-8 continuation byte (`0b10xx_xxxx`) that byte `n` would split.
const fn boundary_at_or_before(src: &[u8], n: usize) -> usize {
    if n >= src.len() {
        return src.len();
    }
    let mut at = n;
    while at > 0 && src[at] & 0xC0 == 0x80 {
        at -= 1;
    }
    at
}

/// The largest power of two dividing `offset`: the most aligned a field placed there can be
/// without a gap before it. `None` at offset 0, where any alignment fits.
const fn alignment_at(offset: usize) -> Option<usize> {
    if offset == 0 {
        None
    } else {
        Some(1 << offset.trailing_zeros())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `unit` repeated to fill `N` bytes, for a `'static` string longer than a limit with no
    /// allocator.
    const fn repeated<const N: usize>(unit: &[u8]) -> [u8; N] {
        let mut out = [0; N];
        let mut i = 0;
        while i < N {
            out[i] = unit[i % unit.len()];
            i += 1;
        }
        out
    }

    static LONG_TYPE: [u8; 2 * MAX_TYPE] = repeated("\u{e9}".as_bytes());
    static LONG_LEAD: [u8; CAPACITY] = repeated(b"N");

    fn text(bytes: &'static [u8]) -> &'static str {
        core::str::from_utf8(bytes).unwrap()
    }

    const fn report(lead: &str, size: usize, align: usize, fields: &[Field]) -> PaddingReport {
        PaddingReport::new().of(lead, size, align, fields, "Advice.")
    }

    #[test]
    fn an_inner_gap_is_named_by_the_fields_around_it() {
        // `{ a: u32, b: u32, c: u64, d: u8, e: u64 }`: flush up to `d`, then 7 bytes before `e`.
        let fields = [
            ("a", "u32", 4, 4),
            ("b", "u32", 4, 4),
            ("c", "u64", 8, 8),
            ("d", "u8", 1, 1),
            ("e", "u64", 8, 8),
        ];
        let r = report("`Mixed` is padded.", 32, 8, &fields);
        let s = r.as_str();
        assert!(
            s.starts_with("`Mixed` is padded. It is 32 bytes and its fields sum to 25. "),
            "{s}"
        );
        assert!(
            s.contains(
                "The first gap is 7 bytes, after `d: u8` (1 byte at offset 16, ending at 17) and \
                 before `e: u64` (8 bytes, 8-aligned, at offset 24)."
            ),
            "{s}"
        );
        assert!(!s.contains("more of padding"), "{s}");
        assert!(
            s.ends_with(
                "To close it, a field at offset 17 can be at most 1-aligned, and `[u8; 7]` fits \
                 exactly. Advice."
            ),
            "{s}"
        );
    }

    #[test]
    fn a_zero_sized_field_takes_no_room_and_leaves_no_gap_before_it() {
        // `{ a: Marker, b: u16 }`, `Marker` zero-sized and 4-aligned: it sits at offset 0, so the
        // struct opens flush, and the gap is the tail its alignment rounds up to.
        let fields = [("a", "Marker", 0, 4), ("b", "u16", 2, 2)];
        let s = report("`Z` is padded.", 4, 4, &fields);
        let s = s.as_str();
        assert!(
            s.contains(
                "The gap is 2 bytes at the end: the last field, `b: u16` (2 bytes at offset 0)"
            ),
            "{s}"
        );
    }

    #[test]
    fn a_later_gap_is_counted_but_the_first_is_named() {
        // `{ a: u8, b: u32, c: u8 }`: 3 bytes before `b`, then 3 of tail padding.
        let fields = [("a", "u8", 1, 1), ("b", "u32", 4, 4), ("c", "u8", 1, 1)];
        let s = report("`Twice` is padded.", 12, 4, &fields);
        let s = s.as_str();
        assert!(
            s.contains(
                "The first gap is 3 bytes, after `a: u8` (1 byte at offset 0, ending at 1) and \
                 before `b: u32` (4 bytes, 4-aligned, at offset 4)."
            ),
            "{s}"
        );
        assert!(s.contains("3 bytes more of padding follow it"), "{s}");
    }

    #[test]
    fn a_tail_gap_names_the_last_field_and_the_alignment() {
        // `{ a: u64, b: u32 }`: flush, then 4 bytes of tail to reach the 8-byte alignment.
        let fields = [("a", "u64", 8, 8), ("b", "u32", 4, 4)];
        let s = report("`Tail` is padded.", 16, 8, &fields);
        let s = s.as_str();
        assert!(
            s.contains(
                "The gap is 4 bytes at the end: the last field, `b: u32` (4 bytes at offset 8), \
                 ends at 12, and the size is rounded up to a multiple of the struct's 8-byte \
                 alignment."
            ),
            "{s}"
        );
        assert!(
            s.contains("a field at offset 12 can be at most 4-aligned, and `[u8; 4]` fits"),
            "{s}"
        );
    }

    #[test]
    fn a_struct_with_no_fields_is_its_alignment() {
        let s = report("`Empty` is padded.", 8, 8, &[]);
        let s = s.as_str();
        assert!(
            s.contains(
                "The gap is 8 bytes at the end: there are no fields, and the size is the \
                 struct's 8-byte alignment."
            ),
            "{s}"
        );
        assert!(s.contains("`[u8; 8]` fits exactly"), "{s}");
    }

    #[test]
    fn a_long_type_is_cut_at_a_character_and_the_numbers_survive() {
        let fields = [("a", "u8", 1, 1), ("b", text(&LONG_TYPE), 8, 8)];
        let s = report("`Long` is padded.", 16, 8, &fields);
        let s = s.as_str();
        assert!(
            s.contains("\u{2026}` (8 bytes, 8-aligned, at offset 8)"),
            "{s}"
        );
        assert!(s.ends_with("fits exactly. Advice."), "{s}");
    }

    #[test]
    fn a_report_that_overflows_its_buffer_ends_in_an_ellipsis() {
        let s = report(text(&LONG_LEAD), 2, 2, &[("a", "u8", 1, 1)]);
        let s = s.as_str();
        assert!(s.len() <= CAPACITY, "{}", s.len());
        assert!(s.ends_with("NNN\u{2026}"), "{s}");
    }

    #[test]
    fn it_is_evaluated_in_a_constant() {
        const R: PaddingReport = report(
            "`C` is padded.",
            8,
            4,
            &[("a", "u8", 1, 1), ("b", "u32", 4, 4)],
        );
        assert!(R.as_str().contains("The first gap is 3 bytes"));
    }
}
