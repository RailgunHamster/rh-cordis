#include "../abi/include/cordis.h"
#include <string.h>
#ifdef CORDIS_SAMPLE_V2
#define SAMPLE_VERSION "2.0.0"
#else
#define SAMPLE_VERSION "1.0.0"
#endif
static const char manifest[]="{\"id\":\"demo.echo\",\"version\":\"" SAMPLE_VERSION "\",\"provides\":[{\"id\":\"echo\",\"version\":\"1.0.0\"}]}";
static int32_t CORDIS_CALL start(void *user,const CordisHostV1 *host, void **instance){
    (void)user; *instance=NULL; return host->abi_version==1 ? 0 : -1;
}
static int32_t CORDIS_CALL echo(void *instance,CordisSlice id,CordisSlice input,CordisWrite write,void *out){
    (void)instance;
    if(id.len!=4 || memcmp(id.ptr,"echo",4)!=0)return -1;
#ifdef CORDIS_SAMPLE_V2
    CordisSlice prefix={(const uint8_t *)"v2:",3};
    if(write(out,prefix)!=0)return -1;
#endif
    return write(out,input);
}
static void CORDIS_CALL stop(void *instance){(void)instance;}
static const CordisPluginV1 api={1,sizeof(CordisPluginV1),{(const uint8_t *)manifest,sizeof(manifest)-1},NULL,start,echo,stop,NULL};
CORDIS_EXPORT const CordisPluginV1 *CORDIS_CALL cordis_plugin_v1(void){return &api;}
