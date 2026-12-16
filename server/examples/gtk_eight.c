/* SPDX-License-Identifier: Apache-2.0
 * Real GTK3 widget gallery for the RMDE theme. No application CSS overrides.
 * Hand declarations match the prior prototype's header-free GTK build.
 * All values below are editable/demo settings, NOT network measurements.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
typedef void W;
extern int gtk_init_check(int*,char***);
extern W* gtk_window_new(int); extern void gtk_window_set_title(W*,const char*);
extern void gtk_window_set_default_size(W*,int,int); extern void gtk_window_set_resizable(W*,int);
extern void gtk_window_set_titlebar(W*,W*); extern void gtk_window_set_transient_for(W*,W*);
extern W* gtk_header_bar_new(void); extern void gtk_header_bar_set_title(W*,const char*);
extern void gtk_header_bar_set_has_subtitle(W*,int); extern void gtk_header_bar_set_show_close_button(W*,int);
extern W* gtk_box_new(int,int); extern void gtk_box_pack_start(W*,W*,int,int,unsigned);
extern void gtk_box_pack_end(W*,W*,int,int,unsigned); extern void gtk_container_add(W*,W*);
extern void gtk_container_set_border_width(W*,unsigned);
extern W* gtk_label_new(const char*); extern void gtk_label_set_text(W*,const char*);
extern void gtk_label_set_xalign(W*,float); extern void gtk_label_set_line_wrap(W*,int);
extern W* gtk_entry_new(void); extern void gtk_entry_set_text(W*,const char*);
extern const char* gtk_entry_get_text(W*); extern void gtk_entry_set_width_chars(W*,int);
extern W* gtk_button_new_with_label(const char*); extern W* gtk_check_button_new_with_label(const char*);
extern W* gtk_radio_button_new_with_label_from_widget(W*,const char*); extern void gtk_toggle_button_set_active(W*,int); extern int gtk_toggle_button_get_active(W*);
extern W* gtk_notebook_new(void); extern int gtk_notebook_append_page(W*,W*,W*);
extern W* gtk_progress_bar_new(void); extern void gtk_progress_bar_set_fraction(W*,double);
extern W* gtk_scale_new_with_range(int,double,double,double); extern void gtk_range_set_value(W*,double);
extern void gtk_scale_set_draw_value(W*,int);
extern W* gtk_separator_new(int); extern W* gtk_text_view_new(void); extern W* gtk_text_view_get_buffer(W*);
extern void gtk_text_buffer_set_text(W*,const char*,int); extern void gtk_text_view_set_monospace(W*,int);
extern void gtk_text_view_set_left_margin(W*,int); extern void gtk_text_view_set_right_margin(W*,int);
extern void gtk_text_view_set_top_margin(W*,int); extern void gtk_text_view_set_bottom_margin(W*,int);
extern W* gtk_scrolled_window_new(W*,W*); extern void gtk_scrolled_window_set_policy(W*,int,int);
extern void gtk_widget_set_hexpand(W*,int); extern void gtk_widget_set_vexpand(W*,int);
extern void gtk_widget_set_size_request(W*,int,int); extern void gtk_widget_set_sensitive(W*,int);
extern void gtk_widget_show_all(W*); extern void gtk_widget_destroy(W*);
extern void gtk_widget_grab_focus(W*); extern void gtk_main(void); extern void gtk_main_quit(void);
extern W* gtk_widget_get_style_context(W*); extern void gtk_style_context_add_class(W*,const char*);
extern int gtk_widget_translate_coordinates(W*,W*,int,int,int*,int*);
extern int gtk_widget_get_allocated_width(W*); extern int gtk_widget_get_allocated_height(W*);
extern W* gtk_settings_get_default(void); extern void g_object_set(void*,const char*,...);
extern void g_object_get(void*,const char*,...); extern void g_free(void*);
extern unsigned g_timeout_add(unsigned,int(*)(void*),void*);
extern unsigned long g_signal_connect_data(void*,const char*,void(*)(void),void*,void*,int);
extern unsigned gtk_get_major_version(void); extern unsigned gtk_get_minor_version(void); extern unsigned gtk_get_micro_version(void);
static W *mainwin,*editorwin,*nameentry,*applybutton,*helpbutton,*status,*check,*tabs,*mainbar,*dialog;
static int applies;
static void entry_changed(W*w,void*d){(void)d;if(!getenv("LMS_TEST_INPUT_LOG"))return;fprintf(stderr,"ENTRY_CHANGED %s\n",gtk_entry_get_text(w));fflush(stderr);}
static void page_changed(W*w,W*p,unsigned n,void*d){(void)w;(void)p;(void)d;fprintf(stderr,"PAGE %u\n",n);fflush(stderr);}
static void check_changed(W*w,void*d){(void)d;fprintf(stderr,"CHECK %d\n",gtk_toggle_button_get_active(w));fflush(stderr);}

static W* label(const char*s){W*w=gtk_label_new(s);gtk_label_set_xalign(w,0);return w;}
static void cls(W*w,const char*s){gtk_style_context_add_class(gtk_widget_get_style_context(w),s);}
static void pack(W*b,W*w,int expand){gtk_box_pack_start(b,w,expand,expand,0);}
static W* box(int orientation,int spacing){return gtk_box_new(orientation,spacing);}
static W* heading(const char*s){W*w=label(s);cls(w,"title-1");return w;}
static void row(W*parent,const char*key,W*value){W*r=box(0,12);W*l=label(key);gtk_widget_set_size_request(l,132,-1);pack(r,l,0);pack(r,value,1);pack(parent,r,0);}
static W* makewin(const char*title,int width,int height,W**header){W*w=gtk_window_new(0);gtk_window_set_title(w,title);gtk_window_set_default_size(w,width,height);gtk_window_set_resizable(w,0);W*h=gtk_header_bar_new();gtk_header_bar_set_title(h,title);gtk_header_bar_set_has_subtitle(h,0);gtk_header_bar_set_show_close_button(h,1);gtk_window_set_titlebar(w,h);if(header)*header=h;return w;}
static void applied(W*w,void*d){(void)w;(void)d;applies++;char b[128];snprintf(b,sizeof b,"Appearance settings applied (%d)",applies);gtk_label_set_text(status,b);fprintf(stderr,"APPLY %d\n",applies);fflush(stderr);}
static void destroy_dialog(W*w,void*d){(void)w;(void)d;dialog=NULL;}
static void close_dialog(W*w,void*d){(void)w;(void)d;if(dialog)gtk_widget_destroy(dialog);}
static void about(W*w,void*d){(void)w;(void)d;if(dialog)return;dialog=makewin("About RMDE",380,210,NULL);gtk_window_set_transient_for(dialog,mainwin);W*b=box(1,12);gtk_container_set_border_width(b,18);gtk_container_add(dialog,b);pack(b,heading("RMDE"),0);W*l=label("The RMDE GTK theme\nOriginal CSS and icons, Apache-2.0\n\nNo blur or animation; the viewer draws shadows.\nNo Microsoft theme files or bundled fonts.");pack(b,l,1);W*r=box(0,8);W*ok=gtk_button_new_with_label("OK");cls(ok,"suggested-action");gtk_box_pack_end(r,ok,0,0,0);pack(b,r,0);g_signal_connect_data(ok,"clicked",(void(*)(void))close_dialog,NULL,NULL,0);g_signal_connect_data(dialog,"destroy",(void(*)(void))destroy_dialog,NULL,NULL,0);gtk_widget_show_all(dialog);}
static void rect(FILE*f,const char*n,W*w){int x=0,y=0;gtk_widget_translate_coordinates(w,mainwin,0,0,&x,&y);fprintf(f,"\"%s\":[%d,%d,%d,%d]",n,x,y,gtk_widget_get_allocated_width(w),gtk_widget_get_allocated_height(w));}
static int metrics(void*d){(void)d;const char*p=getenv("LMS_GTK_METRICS");if(!p)return 0;FILE*f=fopen(p,"w");if(!f)return 0;int anim=1,blink=1;char*font=NULL;g_object_get(gtk_settings_get_default(),"gtk-enable-animations",&anim,"gtk-cursor-blink",&blink,"gtk-font-name",&font,NULL);fprintf(f,"{\"gtk\":\"%u.%u.%u\",\"animations\":%s,\"cursor_blink\":%s,\"font\":\"%s\",",gtk_get_major_version(),gtk_get_minor_version(),gtk_get_micro_version(),anim?"true":"false",blink?"true":"false",font?font:"");rect(f,"entry",nameentry);fputc(',',f);rect(f,"apply",applybutton);fputc(',',f);rect(f,"about",helpbutton);fputc(',',f);rect(f,"check",check);fputc(',',f);rect(f,"tabs",tabs);fputc(',',f);rect(f,"header",mainbar);fprintf(f,"}\n");fclose(f);g_free(font);return 0;}
static int finish(void*d){(void)d;printf("{\"applies\":%d,\"entry\":\"%s\"}\n",applies,gtk_entry_get_text(nameentry));gtk_main_quit();return 0;}
int main(int argc,char**argv){if(!gtk_init_check(&argc,&argv))return 2;
 /* Controlled demo policy. GTK_THEME alone does not override every session setting. */
 g_object_set(gtk_settings_get_default(),"gtk-enable-animations",0,"gtk-cursor-blink",0,"gtk-font-name","Sans 10",NULL);
 mainwin=makewin("Session properties",580,480,&mainbar);
 W*root=box(1,14);gtk_container_set_border_width(root,16);gtk_container_add(mainwin,root);
 pack(root,heading("Display and interaction"),0);
 W*desc=label("Choose how this remote desktop looks and responds.");cls(desc,"dim-label");pack(root,desc,0);
 tabs=gtk_notebook_new();pack(root,tabs,1);
 W*general=box(1,12);gtk_container_set_border_width(general,16);gtk_notebook_append_page(tabs,general,gtk_label_new("General"));
 nameentry=gtk_entry_new();gtk_entry_set_text(nameentry,"Development server");row(general,"Session name:",nameentry);
 W*theme=label("RMDE  /  Light");row(general,"Visual style:",theme);
 W*display=label("1920 x 1080");row(general,"Desktop size:",display);
 pack(general,gtk_separator_new(0),0);
 check=gtk_check_button_new_with_label("Use solid window backgrounds");gtk_toggle_button_set_active(check,1);pack(general,check,0);
 W*noanim=gtk_check_button_new_with_label("Disable animations and window shadows");gtk_toggle_button_set_active(noanim,1);pack(general,noanim,0);
 W*mode=box(0,20);W*light=gtk_radio_button_new_with_label_from_widget(NULL,"Light appearance");W*system=gtk_radio_button_new_with_label_from_widget(light,"System default");gtk_toggle_button_set_active(light,1);pack(mode,light,0);pack(mode,system,0);pack(general,mode,0);
 W*displaypage=box(1,12);gtk_container_set_border_width(displaypage,16);gtk_notebook_append_page(tabs,displaypage,gtk_label_new("Display"));
 pack(displaypage,label("Widget preview - these values are not network measurements."),0);
 W*entry=gtk_entry_new();gtk_entry_set_text(entry,"128 KB/s");row(displaypage,"Bandwidth cap:",entry);
 W*entry2=gtk_entry_new();gtk_entry_set_text(entry2,"5 updates / second");row(displaypage,"Refresh target:",entry2);
 W*scale=gtk_scale_new_with_range(0,0,100,1);gtk_range_set_value(scale,60);gtk_scale_set_draw_value(scale,0);row(displaypage,"Preview slider:",scale);
 W*progress=gtk_progress_bar_new();gtk_progress_bar_set_fraction(progress,.64);row(displaypage,"Progress preview:",progress);
 W*disabled=gtk_button_new_with_label("Unavailable option");gtk_widget_set_sensitive(disabled,0);pack(displaypage,disabled,0);
 W*inputpage=box(1,12);gtk_container_set_border_width(inputpage,16);gtk_notebook_append_page(tabs,inputpage,gtk_label_new("Input"));pack(inputpage,label("The prototype routes pointer and keyboard events by window focus."),0);pack(inputpage,gtk_check_button_new_with_label("Share UTF-8 clipboard text"),0);
 status=label("Ready");cls(status,"dim-label");pack(root,status,0);
 W*actions=box(0,8);helpbutton=gtk_button_new_with_label("About");pack(actions,helpbutton,0);W*cancel=gtk_button_new_with_label("Cancel");applybutton=gtk_button_new_with_label("Apply");cls(applybutton,"suggested-action");gtk_box_pack_end(actions,applybutton,0,0,0);gtk_box_pack_end(actions,cancel,0,0,0);pack(root,actions,0);
 g_signal_connect_data(applybutton,"clicked",(void(*)(void))applied,NULL,NULL,0);g_signal_connect_data(helpbutton,"clicked",(void(*)(void))about,NULL,NULL,0);
 editorwin=makewin("Notes - Text editor",520,350,NULL);W*eroot=box(1,0);gtk_container_add(editorwin,eroot);
 W*menu=box(0,2);cls(menu,"toolbar");const char*names[]={"File","Edit","View","Help"};for(int i=0;i<4;i++){W*b=gtk_button_new_with_label(names[i]);cls(b,"flat");pack(menu,b,0);}pack(eroot,menu,0);
 W*text=gtk_text_view_new();gtk_text_view_set_monospace(text,1);gtk_text_view_set_left_margin(text,16);gtk_text_view_set_right_margin(text,16);gtk_text_view_set_top_margin(text,14);gtk_text_view_set_bottom_margin(text,14);gtk_text_buffer_set_text(gtk_text_view_get_buffer(text),"RMDE appearance notes\n=====================\n\n- Opaque rectangular windows\n- White title bars, a blue border\n- A grey border while inactive\n- Close turns red under the pointer\n- Clear focus and selection states\n\nText, numbers and punctuation:\n0.125  -42  /usr/local/bin/rdehost\n\nThis is a native GTK text view.\n\n",-1);W*scroll=gtk_scrolled_window_new(NULL,NULL);gtk_scrolled_window_set_policy(scroll,1,1);gtk_container_add(scroll,text);pack(eroot,scroll,1);W*st=label("  Plain text     |     UTF-8");cls(st,"statusbar");pack(eroot,st,0);
 g_signal_connect_data(nameentry,"changed",(void(*)(void))entry_changed,NULL,NULL,0);
 g_signal_connect_data(tabs,"switch-page",(void(*)(void))page_changed,NULL,NULL,0);
 g_signal_connect_data(check,"toggled",(void(*)(void))check_changed,NULL,NULL,0);
 gtk_widget_show_all(mainwin);gtk_widget_show_all(editorwin);gtk_widget_grab_focus(nameentry);g_timeout_add(700,metrics,NULL);int seconds=getenv("LMS_GTK_SECONDS")?atoi(getenv("LMS_GTK_SECONDS")):30;if(seconds>0)g_timeout_add((unsigned)seconds*1000,finish,NULL);gtk_main();return 0;
}
