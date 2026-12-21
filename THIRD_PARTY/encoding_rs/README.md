# Licence of the WHATWG encoding data inside encoding_rs

`markise-spell` links the crate `encoding_rs` **0.8.42** (crates.io; licence
`(Apache-2.0 OR MIT) AND BSD-3-Clause`) to decode Hunspell dictionaries in legacy encodings
(ADR 0028). Its code is used under MIT OR Apache-2.0 (the project's own licence texts, at the
repository root). Its encoding index data comes from the WHATWG Encoding Standard under the BSD
3-Clause licence, whose text is in `LICENSE-WHATWG.txt`, copied unchanged from the crate's
`LICENSE-WHATWG`. Binary distributions must keep it (`scripts/package.sh` ships this folder).

When the encoding_rs version changes, compare this text with the new crate's `LICENSE-WHATWG`.
