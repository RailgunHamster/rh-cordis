#include "cordis_host.h"
#include <stdio.h>
#include <string.h>

static CordisSlice text(const char *s) { return (CordisSlice){(const uint8_t *)s, strlen(s)}; }

static int32_t CORDIS_CALL read_score(void *out, CordisSlice data) {
    if (data.len != 4) return -1;
    const uint8_t *p = data.ptr;
    *(uint32_t *)out = p[0] | ((uint32_t)p[1] << 8) | ((uint32_t)p[2] << 16) | ((uint32_t)p[3] << 24);
    return 0;
}

static int score(CordisRuntime *rt, const char *command, uint32_t expected) {
    uint32_t value = 0;
    return cordis_call(rt, text("score"), text("^1"), text(command), read_score, &value) == 0 && value == expected;
}

int main(int argc, char **argv) {
    CordisRuntime *rt = NULL;
    CordisHandle *old = NULL, *next = NULL;
    if (argc != 3 || cordis_host_abi_version() != CORDIS_ABI_V2) return 1;
    int ok = cordis_host_new(text("[]"), &rt) == 0 &&
        cordis_plugin_load(text(argv[1]), &old) == 0 && cordis_install(rt, old, 0) == 0 &&
        score(rt, "get", 7) && score(rt, "inc", 8) &&
        cordis_plugin_load(text(argv[2]), &next) == 0 &&
        cordis_switch_provider(rt, text("missing"), next, 1000) < 0 && score(rt, "get", 8) &&
        cordis_switch_provider(rt, text("demo.echo"), next, 1000) == 0 && score(rt, "get", 8);
    cordis_plugin_free(next);
    cordis_plugin_free(old);
    cordis_host_free(rt);
    if (!ok) return 1;
    puts("C host / C plugin ABI 2: score 7 -> 8, rejected target and committed handover passed.");
    return 0;
}
