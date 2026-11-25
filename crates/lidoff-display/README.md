# lidoff-display

macOS display, keyboard-backlight, and cursor control used by the daemon.

This crate wraps the native C shims for internal display brightness, external display state, keyboard backlight, and cursor locking into small Rust controllers.

- Brightness values are normalized floats and restored through clamped `0.0..=1.0` values.
- Controllers are marked non-thread-safe because the underlying macOS APIs and shim state are process-global.
- Capture external display IDs with `get_state()` and persist them before calling `disable_from_state()`. Its result identifies successfully disabled displays, so partial failures can be restored safely.
- Display state types implement `Serialize`/`Deserialize` because `lidoff-daemon` persists them for recovery.
- Keyboard dimming captures the first backlight reported by CoreBrightness and uses its saved ID for retries and restoration.
- Cursor locking uses CoreGraphics mouse-cursor association, so it works with any pointing device.

## Example

```rust
use lidoff_display::InternalDisplay;

let mut display = InternalDisplay::new();
let state = display.get_state().expect("read brightness");
display.disable().expect("disable display");
display.restore_state(&state).expect("restore display");
```
