//! Field bodies: the layout of records, rows, errors, enum cases and
//! closure environments.

use core::fmt;

use super::header::{HEADER_SIZE, OBJECT_ALIGN};
use super::slot::Slot;

/// The most fields (or captures) one body may have in this implementation
/// (§1.4 requires at least 255).
pub const MAX_FIELDS: usize = 65_535;

/// Presence bits a record's header holds in its `aux` word.
pub const AUX_BITS: u32 = 32;

/// One field given to [`BodyLayout::record`] or [`BodyLayout::closure`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FieldSpec<'a> {
    /// The field's name: its identity in the structural type (§5.4(1)) and
    /// its key in the canonical order. For a closure, any name unique among
    /// its captures.
    pub key: &'a str,
    /// The field's slot. Refinements are not part of it: they change no
    /// representation (§5.11 row 6).
    pub slot: Slot,
    /// Whether the field is optional (`f?: T`, §5.4(3)) and may be absent.
    pub optional: bool,
}

/// Where one presence bit lives.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BitLoc {
    /// Bit `bit` (0 to 31) of the header's `aux` word.
    Aux {
        /// The bit's index.
        bit: u8,
    },
    /// Bit `bit` (0 to 63) of the little-endian `u64` at byte `offset` of
    /// the object.
    Word {
        /// The word's byte offset from the start of the object.
        offset: u32,
        /// The bit's index within the word.
        bit: u8,
    },
}

/// The placement of one field in a body.
///
/// A field that may lack a value reads as `null` when it does (§5.4(3)):
///
/// | Field | Value present when | Field present when |
/// |---|---|---|
/// | `f: T` | always | always |
/// | `f: T?`, or `f?: T` | the pointer is not null (reference); `value_bit` is set (scalar) | (optional) the value is present |
/// | `f?: T?` | as above | `present_bit` is set |
///
/// Only `f?: T?` can be present and `null` at once, so only it has a
/// `present_bit` (§5.4(3), §24.3, §24.4(2)). The bytes of a scalar without a
/// value are zero.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FieldLayout {
    /// Byte offset of the value from the start of the object.
    pub offset: u32,
    /// The field's slot.
    pub slot: Slot,
    /// Whether the field is optional.
    pub optional: bool,
    /// For a scalar that may lack a value: set when it has one.
    pub value_bit: Option<BitLoc>,
    /// For an optional nullable field: set when it is present.
    pub present_bit: Option<BitLoc>,
}

impl FieldLayout {
    /// Whether the field is a reference that must never be null: neither
    /// nullable nor optional.
    #[inline]
    pub const fn is_required_ref(&self) -> bool {
        self.slot.storage().is_ref() && !self.slot.nullable && !self.optional
    }
}

/// Why a body has no layout.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum LayoutError {
    /// More fields than [`MAX_FIELDS`].
    TooManyFields {
        /// The number of fields given.
        count: usize,
    },
    /// Two fields with one key.
    DuplicateField {
        /// The key given twice.
        key: Box<str>,
    },
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::TooManyFields { count } => {
                write!(
                    f,
                    "{count} fields; this implementation allows at most {MAX_FIELDS}"
                )
            }
            LayoutError::DuplicateField { key } => write!(f, "the field `{key}` is given twice"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// The layout of a body of fields after the header: a record, a row, an
/// error, an enum case with a payload, or a closure's captured values.
///
/// The layout depends only on the set of fields (their keys, slots and
/// optionality), never on the order they are written in, so every
/// descriptor of one structural type (§5.4(1)) has the same layout:
///
/// 1. Presence bits are numbered in canonical order (below), each field
///    taking its value bit and then its present bit. A record, row, error
///    or case keeps bits 0 to 31 in its header's `aux`; a closure, whose
///    `aux` names its function, keeps none there. The remaining bits fill
///    little-endian `u64` words placed right after the header.
/// 2. Fields are placed after those words in canonical order: by alignment,
///    largest first, then by key in byte order. As every alignment is at
///    most 8 and the body starts 8-aligned, there is no padding between
///    fields.
/// 3. The size, header included, is rounded up to a multiple of 8.
///
/// Accessors give the fields in the order they were given (the static
/// type's order); [`BodyLayout::placement`] gives the canonical order.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct BodyLayout {
    size: u32,
    aux_bits: u8,
    bit_count: u32,
    bitmap_words: u32,
    fields: Box<[FieldLayout]>,
    placement: Box<[u32]>,
    refs: Box<[u32]>,
}

impl BodyLayout {
    /// The layout of a record, row, error or enum case: presence bits 0 to
    /// 31 in the header's `aux`.
    pub fn record(fields: &[FieldSpec<'_>]) -> Result<BodyLayout, LayoutError> {
        BodyLayout::compute(fields, AUX_BITS)
    }

    /// The layout of a closure's captured values: `aux` holds the
    /// function's index, so every presence bit lives in the bitmap words.
    pub fn closure(captures: &[FieldSpec<'_>]) -> Result<BodyLayout, LayoutError> {
        BodyLayout::compute(captures, 0)
    }

    fn compute(fields: &[FieldSpec<'_>], aux_capacity: u32) -> Result<BodyLayout, LayoutError> {
        if fields.len() > MAX_FIELDS {
            return Err(LayoutError::TooManyFields {
                count: fields.len(),
            });
        }
        let mut by_key: Vec<u32> = (0..fields.len() as u32).collect();
        by_key.sort_unstable_by(|&a, &b| fields[a as usize].key.cmp(fields[b as usize].key));
        for w in by_key.windows(2) {
            if fields[w[0] as usize].key == fields[w[1] as usize].key {
                return Err(LayoutError::DuplicateField {
                    key: fields[w[0] as usize].key.into(),
                });
            }
        }
        let mut placement = by_key;
        // A stable sort keeps the key order within one alignment.
        placement.sort_by_key(|&i| core::cmp::Reverse(fields[i as usize].slot.storage().align()));

        // Presence bits, in canonical order.
        let mut value_bits = vec![None; fields.len()];
        let mut present_bits = vec![None; fields.len()];
        let mut bit_count = 0u32;
        for &i in &placement {
            let f = &fields[i as usize];
            let scalar = !f.slot.storage().is_ref();
            if scalar && (f.slot.nullable || f.optional) {
                value_bits[i as usize] = Some(bit_count);
                bit_count += 1;
            }
            if f.optional && f.slot.nullable {
                present_bits[i as usize] = Some(bit_count);
                bit_count += 1;
            }
        }
        let aux_bits = bit_count.min(aux_capacity);
        let bitmap_words = (bit_count - aux_bits).div_ceil(64);
        let locate = |bit: u32| -> BitLoc {
            if bit < aux_bits {
                BitLoc::Aux { bit: bit as u8 }
            } else {
                let rest = bit - aux_bits;
                BitLoc::Word {
                    offset: HEADER_SIZE as u32 + 8 * (rest / 64),
                    bit: (rest % 64) as u8,
                }
            }
        };

        // Offsets, in canonical order.
        let mut offsets = vec![0u32; fields.len()];
        let mut at = HEADER_SIZE as u32 + 8 * bitmap_words;
        for &i in &placement {
            let s = fields[i as usize].slot.storage();
            at = at.next_multiple_of(s.align());
            offsets[i as usize] = at;
            at += s.size();
        }
        let size = at.next_multiple_of(OBJECT_ALIGN as u32);

        let layouts: Box<[FieldLayout]> = fields
            .iter()
            .enumerate()
            .map(|(i, f)| FieldLayout {
                offset: offsets[i],
                slot: f.slot,
                optional: f.optional,
                value_bit: value_bits[i].map(locate),
                present_bit: present_bits[i].map(locate),
            })
            .collect();
        let mut refs: Vec<u32> = layouts
            .iter()
            .filter(|f| f.slot.storage().is_ref())
            .map(|f| f.offset)
            .collect();
        refs.sort_unstable();
        Ok(BodyLayout {
            size,
            aux_bits: aux_bits as u8,
            bit_count,
            bitmap_words,
            fields: layouts,
            placement: placement.into_boxed_slice(),
            refs: refs.into_boxed_slice(),
        })
    }

    /// The object's size in bytes, header included; a multiple of 8.
    #[inline]
    pub fn size(&self) -> u32 {
        self.size
    }

    /// The fields, in the order they were given.
    #[inline]
    pub fn fields(&self) -> &[FieldLayout] {
        &self.fields
    }

    /// The field given at position `index`.
    #[inline]
    pub fn field(&self, index: usize) -> Option<&FieldLayout> {
        self.fields.get(index)
    }

    /// Indexes of the fields (as given) in canonical placement order.
    #[inline]
    pub fn placement(&self) -> &[u32] {
        &self.placement
    }

    /// Byte offsets of every reference field, ascending: what releasing the
    /// object releases (each may be null).
    #[inline]
    pub fn refs(&self) -> &[u32] {
        &self.refs
    }

    /// The number of presence bits.
    #[inline]
    pub fn bit_count(&self) -> u32 {
        self.bit_count
    }

    /// Presence bits held in the header's `aux` word (bits `0..aux_bits`).
    #[inline]
    pub fn aux_bits(&self) -> u32 {
        u32::from(self.aux_bits)
    }

    /// Bitmap words between the header and the first field.
    #[inline]
    pub fn bitmap_words(&self) -> u32 {
        self.bitmap_words
    }
}
