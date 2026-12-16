/* SPDX-License-Identifier: Apache-2.0 */
#include "compose.h"
#include <string.h>
#include <limits.h>
static int min(int a,int b){return a<b?a:b;} static int max(int a,int b){return a>b?a:b;}
static int contains(struct lms_rect a,struct lms_rect b){return a.w>0&&a.h>0&&a.x<=b.x&&a.y<=b.y&&(int64_t)a.x+a.w>=(int64_t)b.x+b.w&&(int64_t)a.y+a.h>=(int64_t)b.y+b.h;}
static int solid(const struct lms_layer*l,struct lms_rect r){
    struct lms_rect bounds={l->x,l->y,l->width,l->height};if(!contains(bounds,r))return 0;
    if(l->format==1)return 1;
    r.x-=l->x;r.y-=l->y;
    for(unsigned i=0;i<l->nopaque;i++)if(contains(l->opaque[i],r))return 1;
    return 0;
}
static unsigned div255(unsigned v){v+=128;return (v+(v>>8))>>8;}
int lms_compose(uint8_t*dst,int32_t width,int32_t height,int32_t stride,
    struct lms_rect dirty,const struct lms_layer*ls,size_t n,
    uint32_t bgra,int mode,struct lms_comp_stats*st){
    if(!dst||!st||width<=0||height<=0||width>16384||height>16384||stride<width*4||n>384||(n&&!ls)||mode<0||mode>1)return -1;
    for(size_t i=0;i<n;i++)if(!ls[i].pixels||ls[i].width<=0||ls[i].height<=0||ls[i].width>8192||ls[i].height>8192||ls[i].stride<ls[i].width*4||ls[i].format>1||ls[i].nopaque>8||ls[i].x < -32768||ls[i].x>32768||ls[i].y < -32768||ls[i].y>32768)return -1;
    int x0=max(0,dirty.x),y0=max(0,dirty.y);
    int64_t xr=(int64_t)dirty.x+dirty.w,yr=(int64_t)dirty.y+dirty.h;
    int x1=xr<0?0:(int)(xr>width?width:xr),y1=yr<0?0:(int)(yr>height?height:yr);
    if(dirty.w<=0||dirty.h<=0||x0>=x1||y0>=y1)return 0;
    struct lms_rect clipped={x0,y0,x1-x0,y1-y0};size_t first=0;int covered=0;
    /* One conservative full-rectangle coverage test. No general region algebra. */
    for(size_t k=n;k>0;k--)if(solid(&ls[k-1],clipped)){first=k-1;covered=1;st->layers_skipped+=first;break;}
    if(!covered){uint8_t b=(uint8_t)bgra,g=(uint8_t)(bgra>>8),r=(uint8_t)(bgra>>16);
        for(int y=y0;y<y1;y++){uint8_t*d=dst+(size_t)y*stride+(size_t)x0*4;for(int x=x0;x<x1;x++,d+=4){d[0]=b;d[1]=g;d[2]=r;d[3]=255;}}
        st->pixels_written+=(uint64_t)(x1-x0)*(y1-y0);
    }
    for(size_t k=first;k<n;k++){
        const struct lms_layer*l=&ls[k];int a=max(x0,l->x),b=max(y0,l->y),c=min(x1,l->x+l->width),e=min(y1,l->y+l->height);if(a>=c||b>=e)continue;
        for(int y=b;y<e;y++){
            const uint8_t*s=l->pixels+(size_t)(y-l->y)*l->stride+(size_t)(a-l->x)*4;
            uint8_t*d=dst+(size_t)y*stride+(size_t)a*4;
            struct lms_rect row={a,y,c-a,1};int opaque=solid(l,row);
            if(opaque){size_t bytes=(size_t)(c-a)*4;memcpy(d,s,bytes);for(int x=a;x<c;x++)d[(size_t)(x-a)*4+3]=255;st->source_bytes+=bytes;st->opaque_pixels+=c-a;st->pixels_written+=c-a;continue;}
            for(int x=a;x<c;x++,s+=4,d+=4){unsigned alpha=s[3];st->source_bytes+=4;
                if(alpha==0 || (mode==1&&alpha<128)){st->transparent_pixels++;continue;}
                if(alpha==255 || mode==1){d[0]=s[0];d[1]=s[1];d[2]=s[2];d[3]=255;st->opaque_pixels++;}
                else{unsigned inv=255-alpha;for(int q=0;q<3;q++){unsigned v=s[q]+div255(d[q]*inv);d[q]=(uint8_t)(v>255?255:v);}d[3]=255;st->blended_pixels++;st->destination_read_bytes+=4;}
                st->pixels_written++;
            }
        }
    }
    return 0;
}
