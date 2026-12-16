/* SPDX-License-Identifier: Apache-2.0
 * Real system GTK3/GDK software client. Opaque declarations avoid dev headers.
 */
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
typedef void GtkWidget;
extern int gtk_init_check(int*,char***);extern GtkWidget*gtk_window_new(int);extern void gtk_window_set_title(GtkWidget*,const char*);extern void gtk_window_set_default_size(GtkWidget*,int,int);
extern GtkWidget*gtk_box_new(int,int);extern GtkWidget*gtk_label_new(const char*);extern GtkWidget*gtk_entry_new(void);extern void gtk_entry_set_text(GtkWidget*,const char*);extern const char*gtk_entry_get_text(GtkWidget*);extern GtkWidget*gtk_button_new_with_label(const char*);extern void gtk_container_add(GtkWidget*,GtkWidget*);extern void gtk_box_pack_start(GtkWidget*,GtkWidget*,int,int,unsigned);extern void gtk_widget_show_all(GtkWidget*);extern void gtk_widget_grab_focus(GtkWidget*);extern void gtk_main(void);extern void gtk_main_quit(void);
extern unsigned g_timeout_add(unsigned,int(*)(void*),void*);extern unsigned long g_signal_connect_data(void*,const char*,void(*)(void),void*,void*,int);
static GtkWidget*entry;static int clicks;
static double timestamp(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec/1e9;}
static void changed(void*w,void*d){(void)w;(void)d;fprintf(stderr,"GTK_ENTRY %.6f %s\n",timestamp(),gtk_entry_get_text(entry));}
static void clicked(void*b,void*d){(void)b;(void)d;clicks++;fprintf(stderr,"GTK_CLICK %.6f\n",timestamp());gtk_entry_set_text(entry,"Button clicked: native GTK event received");}
static int done(void*d){(void)d;printf("{\"gtk_initialized\":true,\"clicks\":%d,\"entry\":\"%s\"}\n",clicks,gtk_entry_get_text(entry));gtk_main_quit();return 0;}
int main(int argc,char**argv){if(!gtk_init_check(&argc,&argv)){fprintf(stderr,"GTK init failed\n");return 2;}GtkWidget*w=gtk_window_new(0);gtk_window_set_title(w,"GTK Controls");gtk_window_set_default_size(w,720,360);GtkWidget*b=gtk_box_new(1,12);gtk_container_add(w,b);gtk_box_pack_start(b,gtk_label_new("Native GTK3 / private IPC / shared-memory pixels"),0,0,12);entry=gtk_entry_new();gtk_entry_set_text(entry,"Editable text: 123.45 -- no Xvfb, no Wayland compositor");gtk_box_pack_start(b,entry,0,0,12);GtkWidget*button=gtk_button_new_with_label("Click me (server-injected pointer event)");gtk_box_pack_start(b,button,0,0,12);g_signal_connect_data(button,"clicked",(void(*)(void))clicked,0,0,0);gtk_box_pack_start(b,gtk_label_new("abcdefghijklmnopqrstuvwxyz 0123456789\nThe actual GTK/Cairo raster is captured, not a generated screenshot."),0,0,12);g_signal_connect_data(entry,"changed",(void(*)(void))changed,0,0,0);gtk_widget_show_all(w);gtk_widget_grab_focus(entry);g_timeout_add(4000,done,0);gtk_main();return 0;}
