// SPDX-License-Identifier: Apache-2.0
// Compile build-machine XKB data so the target needs no keymap files.
#include <stdio.h>
#include <stdlib.h>
#include <xkbcommon/xkbcommon.h>

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    struct xkb_context *ctx = xkb_context_new(
        XKB_CONTEXT_NO_DEFAULT_INCLUDES | XKB_CONTEXT_NO_ENVIRONMENT_NAMES);
    if (!ctx || !xkb_context_include_path_append(ctx, "/usr/share/X11/xkb")) return 1;
    struct xkb_rule_names names = {
        .rules = "evdev", .model = "pc105", .layout = argv[1],
        .variant = "", .options = "",
    };
    struct xkb_keymap *map = xkb_keymap_new_from_names(ctx, &names, 0);
    char *text = map ? xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1) : NULL;
    FILE *file = text ? fopen(argv[2], "w") : NULL;
    if (!file || fputs(text, file) == EOF || fclose(file) != 0) {
        fprintf(stderr, "could not compile keymap %s\n", argv[1]);
        return 1;
    }
    free(text);
    xkb_keymap_unref(map);
    xkb_context_unref(ctx);
    return 0;
}
