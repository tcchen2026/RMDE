/* SPDX-License-Identifier: Apache-2.0 */
#include <stdint.h>
#include <stddef.h>
void rd_xor(const uint8_t*a,const uint8_t*b,uint8_t*d,size_t n){for(size_t i=0;i<n;i++)d[i]=a[i]^b[i];}

/* Decode into an owned BGRA surface, never into a shared framebuffer or the
 * raw delta base. Clamp quantization overshoot to maintain premultiplied RGB. */
int rd_window_expand(const uint8_t*src,int w,int h,int alpha,int color_bytes,
 uint8_t*dst,int dw,int dh,int x,int y){
 if(!src||!dst||w<=0||h<=0||dw<=0||dh<=0||x<0||y<0||x>dw-w||y>dh-h||alpha<0||alpha>1||(color_bytes!=1&&color_bytes!=2))return -1;
 int step=color_bytes+alpha;
 for(int j=0;j<h;j++)for(int i=0;i<w;i++){
  const uint8_t*p=src+((size_t)j*w+i)*step;unsigned q=p[0],a=alpha?p[color_bytes]:255;
  uint8_t*d=dst+((size_t)(y+j)*dw+x+i)*4;
  unsigned r,g,b;
  if(color_bytes==2){q|=(unsigned)p[1]<<8;r=q>>11;g=(q>>5)&63;b=q&31;r=(r<<3)|(r>>2);g=(g<<2)|(g>>4);b=(b<<3)|(b>>2);}
  else{r=((q>>5)&7)*255/7;g=((q>>2)&7)*255/7;b=(q&3)*255/3;}
  d[0]=b>a?a:b;d[1]=g>a?a:g;d[2]=r>a?a:r;d[3]=a;
 }
 return 0;
}
