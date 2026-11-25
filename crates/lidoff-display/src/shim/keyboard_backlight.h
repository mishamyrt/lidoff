#ifndef LIDOFF_KEYBOARD_BACKLIGHT_H
#define LIDOFF_KEYBOARD_BACKLIGHT_H

#include <stdbool.h>
#include <stdint.h>

float KeyboardBacklightGet(uint64_t *keyboard_id, bool select_first);
uint8_t KeyboardBacklightSet(uint64_t keyboard_id, float brightness);

#endif /* LIDOFF_KEYBOARD_BACKLIGHT_H */
