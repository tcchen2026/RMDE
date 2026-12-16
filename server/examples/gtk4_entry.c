/* SPDX-License-Identifier: Apache-2.0
 * A GTK 4 window with a focused entry, for ime-v1 tests: prints the entry's
 * text to stderr on every change. Opaque declarations avoid dev headers.
 */
#include <stdio.h>
typedef void GtkWidget;
extern int gtk_init_check(void);extern GtkWidget*gtk_window_new(void);extern void gtk_window_set_title(GtkWidget*,const char*);extern void gtk_window_set_default_size(GtkWidget*,int,int);
extern GtkWidget*gtk_entry_new(void);extern const char*gtk_editable_get_text(GtkWidget*);extern void gtk_window_set_child(GtkWidget*,GtkWidget*);extern void gtk_window_present(GtkWidget*);extern int gtk_widget_grab_focus(GtkWidget*);
extern int g_main_context_iteration(void*,int);extern unsigned long g_signal_connect_data(void*,const char*,void(*)(void),void*,void*,int);
static void changed(GtkWidget*e,void*d){(void)d;fprintf(stderr,"GTK4_ENTRY %s\n",gtk_editable_get_text(e));}
int main(void){if(!gtk_init_check()){fprintf(stderr,"GTK init failed\n");return 2;}GtkWidget*w=gtk_window_new();gtk_window_set_title(w,"GTK4 Entry");gtk_window_set_default_size(w,480,120);GtkWidget*e=gtk_entry_new();gtk_window_set_child(w,e);g_signal_connect_data(e,"changed",(void(*)(void))changed,0,0,0);gtk_window_present(w);gtk_widget_grab_focus(e);for(;;)g_main_context_iteration(0,1);}
