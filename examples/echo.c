#include "../abi/include/cordis.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#ifdef CORDIS_SAMPLE_V2
#define SAMPLE_VERSION "2.0.0"
#else
#define SAMPLE_VERSION "1.0.0"
#endif

static const char manifest[] =
    "{\"id\":\"demo.echo\",\"version\":\"" SAMPLE_VERSION "\",\"provides\":["
    "{\"id\":\"echo\",\"version\":\"1.0.0\"},{\"id\":\"score\",\"version\":\"1.0.0\"}]}";

typedef struct { _Atomic(uint32_t) score; atomic_bool paused; } Instance;

static int matches(CordisSlice s, const char *text) {
    return s.len == strlen(text) && memcmp(s.ptr, text, s.len) == 0;
}

static int32_t write_score(uint32_t score, CordisWrite write, void *out) {
    uint8_t b[4] = {(uint8_t)score, (uint8_t)(score >> 8), (uint8_t)(score >> 16), (uint8_t)(score >> 24)};
    return write(out, (CordisSlice){b, sizeof(b)});
}

static int32_t CORDIS_CALL export_state(void *instance, CordisWrite write, void *out) {
    Instance *i = instance;
    atomic_store(&i->paused, 1);
    return write_score(atomic_load(&i->score), write, out);
}

static int32_t CORDIS_CALL import_state(void *instance, CordisSlice state) {
    if (state.len != 4) return -1;
    const uint8_t *b = state.ptr;
    uint32_t score = b[0] | ((uint32_t)b[1] << 8) | ((uint32_t)b[2] << 16) | ((uint32_t)b[3] << 24);
    atomic_store(&((Instance *)instance)->score, score);
    return 0;
}

static int32_t CORDIS_CALL resume(void *instance) { atomic_store(&((Instance *)instance)->paused, 0); return 0; }

static int32_t CORDIS_CALL start(void *user, const CordisHostV2 *host, void **out, CordisHandoverV2 *handover) {
    (void)user;
    if (!host || host->abi_version != CORDIS_ABI_V2 || host->struct_size < sizeof(*host)) return -1;
    Instance *i = malloc(sizeof(*i));
    if (!i) return -1;
    atomic_init(&i->score, 7);
    atomic_init(&i->paused, 1);
    *out = i;
    *handover = (CordisHandoverV2){export_state, import_state, resume};
    return 0;
}

static int32_t CORDIS_CALL call(void *instance, CordisSlice id, CordisSlice input, CordisWrite write, void *out) {
    Instance *i = instance;
    if (atomic_load(&i->paused)) return -1;
    if (matches(id, "score")) {
        if (matches(input, "inc")) return write_score(atomic_fetch_add(&i->score, 1) + 1, write, out);
        if (matches(input, "get")) return write_score(atomic_load(&i->score), write, out);
        return -1;
    }
    if (!matches(id, "echo")) return -1;
#ifdef CORDIS_SAMPLE_V2
    if (write(out, (CordisSlice){(const uint8_t *)"v2:", 3}) != 0) return -1;
#endif
    return write(out, input);
}

static void CORDIS_CALL stop(void *instance) { free(instance); }
static const CordisPluginV2 api = {CORDIS_ABI_V2, sizeof(CordisPluginV2),
    {(const uint8_t *)manifest, sizeof(manifest)-1}, NULL, start, call, stop, NULL};

CORDIS_EXPORT const CordisPluginV2 *CORDIS_CALL cordis_plugin_v2(void) { return &api; }
