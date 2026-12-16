/* SPDX-License-Identifier: Apache-2.0
 * Repaint storm for tests: a 1280x720 GTK3 window that fills itself with
 * fresh random noise at 60 fps, the worst case for every codec.
 * Opaque declarations avoid dev headers, as in the other GTK examples.
 */
#include <stddef.h>
#include <stdint.h>
#include <signal.h>
typedef void W;
typedef void cairo_t;
typedef void cairo_surface_t;
extern int gtk_init_check(int*,char***);
extern W*gtk_window_new(int);
extern void gtk_window_set_title(W*,const char*);
extern void gtk_window_set_default_size(W*,int,int);
extern void gtk_window_present(W*);
extern void gtk_window_deiconify(W*);
extern void gtk_window_iconify(W*);
extern void gtk_widget_set_size_request(W*,int,int);
extern W*gtk_drawing_area_new(void);
extern void gtk_container_add(W*,W*);
extern void gtk_widget_show_all(W*);
extern void gtk_widget_queue_draw(W*);
extern int gtk_widget_get_allocated_width(W*);
extern int gtk_widget_get_allocated_height(W*);
extern void gtk_main(void);
extern void gtk_main_quit(void);
extern unsigned long g_signal_connect_data(void*,const char*,void(*)(void),void*,void*,int);
extern unsigned g_timeout_add(unsigned,int(*)(void*),void*);
extern cairo_surface_t*cairo_image_surface_create(int,int,int);
extern unsigned char*cairo_image_surface_get_data(cairo_surface_t*);
extern int cairo_image_surface_get_stride(cairo_surface_t*);
extern void cairo_surface_flush(cairo_surface_t*);
extern void cairo_surface_mark_dirty(cairo_surface_t*);
extern void cairo_surface_destroy(cairo_surface_t*);
extern void cairo_set_source_surface(cairo_t*,cairo_surface_t*,double,double);
extern void cairo_paint(cairo_t*);
#define CAIRO_FORMAT_RGB24 1

static cairo_surface_t*surface;
static int sw,sh;
static W*window;
static volatile sig_atomic_t show_window;
static uint64_t state=0x9e3779b97f4a7c15u;

static uint32_t noise(void){state^=state<<13;state^=state>>7;state^=state<<17;return (uint32_t)state;}

static int draw(W*w,cairo_t*cr,void*d){
    (void)d;
    int width=gtk_widget_get_allocated_width(w),height=gtk_widget_get_allocated_height(w);
    if(!surface||sw!=width||sh!=height){
        if(surface)cairo_surface_destroy(surface);
        surface=cairo_image_surface_create(CAIRO_FORMAT_RGB24,width,height);sw=width;sh=height;
    }
    cairo_surface_flush(surface);
    unsigned char*p=cairo_image_surface_get_data(surface);int stride=cairo_image_surface_get_stride(surface);
    for(int y=0;y<height;y++){uint32_t*row=(uint32_t*)(p+(size_t)y*stride);for(int x=0;x<width;x++)row[x]=noise();}
    cairo_surface_mark_dirty(surface);
    cairo_set_source_surface(cr,surface,0,0);cairo_paint(cr);
    return 1;
}

/* The harness restores this minimized test window without a desktop shell. */
static void show(int sig){show_window=sig==SIGUSR1?1:2;}
static int tick(void*area){
    if(show_window==1){show_window=0;gtk_window_deiconify(window);gtk_window_present(window);}
    else if(show_window==2){show_window=0;gtk_window_iconify(window);}
    gtk_widget_queue_draw(area);return 1;
}

int main(int argc,char**argv){
    if(!gtk_init_check(&argc,&argv))return 1;
    W*win=gtk_window_new(0),*area=gtk_drawing_area_new();
    window=win;signal(SIGUSR1,show);signal(SIGUSR2,show);
    gtk_window_set_title(win,"Storm");gtk_window_set_default_size(win,1280,720);
    /* Keep the workload size when the compositor configures a smaller window. */
    gtk_widget_set_size_request(area,1280,720);
    gtk_container_add(win,area);
    g_signal_connect_data(area,"draw",(void(*)(void))draw,0,0,0);
    g_signal_connect_data(win,"destroy",(void(*)(void))gtk_main_quit,0,0,0);
    gtk_widget_show_all(win);
    g_timeout_add(16,tick,area);
    gtk_main();
    return 0;
}
