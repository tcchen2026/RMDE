// SPDX-License-Identifier: Apache-2.0
/* GTK3 window/resize churn from the Lead's tmp/leaks probe.
 * usage: gtk-churn windows|resize CYCLES, or cjk generic|reference. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include "test_accounts.h"
typedef void W;
extern int gtk_init_check(int*,char***);extern W*gtk_window_new(int);extern void gtk_window_set_title(W*,const char*);
extern void gtk_window_set_default_size(W*,int,int);extern void gtk_widget_show_all(W*);extern void gtk_widget_destroy(W*);
extern W*gtk_label_new(const char*);extern void gtk_container_add(W*,W*);extern int g_main_context_iteration(void*,int);
extern void gtk_window_resize(W*,int,int);extern W*gtk_settings_get_default(void);extern void g_object_set(void*,const char*,...);
extern void gtk_window_set_decorated(W*,int);extern void gtk_label_set_markup(W*,const char*);
extern void g_object_get(void*,const char*,...);extern void g_free(void*);
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec/1e9;}
static void spin(double s){double end=now()+s;while(now()<end){while(g_main_context_iteration(0,0)){}usleep(5000);}}
int main(int argc,char**argv){
 test_require_account();
if(argc<3)return 2;const char*mode=argv[1];long n=atol(argv[2]);
 if(!gtk_init_check(&argc,&argv))return 3;
 if(!strcmp(mode,"defaults")){
  W*window=gtk_window_new(0);gtk_window_set_title(window,"H2 defaults");gtk_widget_show_all(window);spin(.2);
  int blink=-1,animations=-1;char*layout=NULL;
  g_object_get(gtk_settings_get_default(),"gtk-cursor-blink",&blink,"gtk-enable-animations",&animations,"gtk-decoration-layout",&layout,NULL);
  printf("H2_GTK_DEFAULTS %d %d %s\n",blink,animations,layout?layout:"<none>");fflush(stdout);
  g_free(layout);gtk_widget_destroy(window);return 0;
 }
 g_object_set(gtk_settings_get_default(),"gtk-enable-animations",0,"gtk-cursor-blink",0,NULL);
 if(!strcmp(mode,"cjk")){
  W*window=gtk_window_new(0);W*label=gtk_label_new(NULL);char markup[256];
  const char*family=!strcmp(argv[2],"reference")?"VibeOffice Mono":"monospace";
  snprintf(markup,sizeof markup,"<span font_family=\"%s\" size=\"14336\">A0 中文测试</span>",family);
  gtk_window_set_title(window,"N5 CJK");gtk_window_set_decorated(window,0);gtk_window_set_default_size(window,320,120);
  gtk_label_set_markup(label,markup);gtk_container_add(window,label);gtk_widget_show_all(window);
  for(;;)spin(.1);
 }
 W*win=0;
 for(long i=0;!n||i<n;i++){
  if(!strcmp(mode,"windows")){win=gtk_window_new(0);gtk_window_set_title(win,"churn");gtk_window_set_default_size(win,220,120);
   gtk_container_add(win,gtk_label_new("churn"));gtk_widget_show_all(win);spin(.3);gtk_widget_destroy(win);spin(.05);}
  else{if(!win){win=gtk_window_new(0);gtk_window_set_title(win,"resize");gtk_container_add(win,gtk_label_new("resize"));gtk_widget_show_all(win);}
   gtk_window_resize(win,200+(int)(i%300),120+(int)((i*7)%200));spin(.25);}
  printf("{\"cycle\":%ld}\n",i+1);fflush(stdout);}
 return 0;}
