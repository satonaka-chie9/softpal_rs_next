# Kakehana save text layout

## Native evidence

The read-only `kakehana.exe` inspected for this note is PE32 x86 with SHA-256
`f485156f016f6e069f312361e3b72a07eea19ba41f08aa06ed1663f7cc95b1bd`. Its
`save_set_text_rect` handler at `0x004491A0` consumes two 32-bit values and
stores them at task-context offsets `+0x2244` and `+0x2248`. The save-title draw
path passes those values, in that order, to the helper at `0x00455110`.

Static disassembly of that helper uses the first value as the maximum line
width and the second as the maximum height. It wraps text when the current
line exceeds the width, advances wrapped lines by `font_size + 2`, and writes
the Shift-JIS ellipsis bytes `0x81 0x63` when further lines exceed the height.
These are observations from the binary, not a runtime trace.

The companion `dll/Pal.dll` inspected here has SHA-256
`6aba33313394fc7c0bf9323a31b2e5113e970c3e4261bc8c1c6f8056976ce0da`.
Its `PalFontDrawText` export at `0x100AB1B0` forwards the caller's width and
height to its internal draw routine. The Kakehana VM extcall is distinct from
this PAL export ABI; no PAL ABI declaration was changed.

Analysis used local GNU `objdump` because REA native-analysis tools were not
available in the session. No executable was run and the game directory was
not modified.

## Implementation state

`pal-vm` treats `save_set_text_rect` as `(width, height)`, wraps and truncates
save labels, and crops their surfaces. A user-provided runtime log showed that
`savedaydraw` and `savetimedraw` draw separate labels on the same row at
`x=215` and `x=295`. Applying the entire text-rectangle width to each label
independently still let the time run past the slot. The portable layout now
shares that row width from its leftmost label, limits each label at the next
label's anchor, and reflows the row whenever either label or the rectangle is
updated. Date/time remain single-line, shrinking to the configured minimum
font size before using the native-style ellipsis. This row allocation is a
portable layout correction based on the observed call positions; it is not a
claim that the native engine performs this exact reflow. Debug logs now expose
the configured rectangle and each label's effective bounds/font size.

Save time and date use the script-configured save font size (16 px when the
script leaves it unset), shrinking only as needed down to 10 px to fit their
single-line slots. A late `save_set_font_size` call reflows labels already
drawn. Save titles continue to wrap at the configured size.

Thumbnail capture now rasterizes the ordered sprite scene before downscaling,
so sprite transforms, source rectangles, and alpha compositing are reflected in
the saved preview. When an older portable save has an all-black thumbnail but
still carries a scene snapshot, `thumbnail_set` rebuilds the preview from that
snapshot without modifying the save file. Native-only saves without a usable
thumbnail or portable scene snapshot cannot be reconstructed this way.

ADV text cache dimensions now include each line's actual rasterized extent,
not only its logical font measurement. The final typewriter reveal boundary
also includes the raster padding, preventing the edge of the last glyph from
being clipped.

## Runtime validation

Focused tests verify save-label wrapping, ellipsis, late rectangle and font
configuration, shared date/time row width, scene-composited thumbnail capture,
and recovery of blank thumbnails from portable snapshots. These tests exercise
the portable implementation only; visual confirmation against the native game
remains outstanding.
