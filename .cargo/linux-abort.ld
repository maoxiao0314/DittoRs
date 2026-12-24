/* With fat LTO, Rust's precompiled standard library can retain unwind data in
   the final Rust object. Keep all CRT and foreign objects' unwind records. */
SECTIONS { /DISCARD/ : { *.rcgu.o(.eh_frame .eh_frame.*) } }
INSERT AFTER .text;
