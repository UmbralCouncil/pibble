#include <gtk/gtk.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct Bench Bench;
typedef struct { GtkWidget parent; Bench *bench; unsigned rows; } Probe;
typedef GtkWidgetClass ProbeClass;
struct Bench {
  GtkApplication *app;
  GtkWidget *window;
  Probe *panes[4];
  unsigned pane_count, frame, mode, rows;
  gint64 snapshot_us, queued_at, after_paint_us[240], intervals_us[240], last_paint;
  unsigned paint_count, presentation_count;
  GdkTexture *texture;
};
G_DEFINE_TYPE(Probe, probe, GTK_TYPE_WIDGET)
static void probe_snapshot(GtkWidget *widget, GtkSnapshot *snapshot) {
  Probe *self = (Probe *)widget;
  Bench *b = self->bench;
  gint64 start = g_get_monotonic_time();
  GdkRGBA fg = {0.85, 0.87, 0.91, 1}, bg = {0.04, 0.05, 0.07, 1};
  graphene_rect_t rect = GRAPHENE_RECT_INIT(0, 0, gtk_widget_get_width(widget), gtk_widget_get_height(widget));
  gtk_snapshot_append_color(snapshot, &bg, &rect);
  for (unsigned row = 0; row < self->rows; row++) {
    char text[256];
    unsigned id = row + ((b->mode == 1 || b->mode == 3) ? b->frame : 0);
    if (b->mode == 2)
      g_snprintf(text, sizeof text, "%03u café 世界 😀 👩‍💻 עברית é こんにちは 한글", id);
    else
      g_snprintf(text, sizeof text, "%06u git status printf abcdefghijklmnopqrstuvwxyz 0123456789", id);
    PangoLayout *layout = gtk_widget_create_pango_layout(widget, text);
    graphene_point_t point = GRAPHENE_POINT_INIT(4, row * 20);
    gtk_snapshot_save(snapshot);
    gtk_snapshot_translate(snapshot, &point);
    gtk_snapshot_append_layout(snapshot, layout, &fg);
    gtk_snapshot_restore(snapshot);
    g_object_unref(layout);
  }
  if (b->mode == 3 && b->texture) {
    for (unsigned i = 0; i < 16; i++) {
      graphene_rect_t r = GRAPHENE_RECT_INIT((i % 8) * 68, (i / 8) * 68, 64, 64);
      gtk_snapshot_append_texture(snapshot, b->texture, &r);
    }
  }
  b->snapshot_us += g_get_monotonic_time() - start;
}
static void probe_class_init(ProbeClass *klass) { GTK_WIDGET_CLASS(klass)->snapshot = probe_snapshot; }
static void probe_init(Probe *self) { self->rows = 40; }
static int cmp64(const void *a, const void *b) { gint64 x = *(const gint64 *)a, y = *(const gint64 *)b; return (x > y) - (x < y); }
static void after_paint(GdkFrameClock *clock, Bench *b) {
  gint64 now = g_get_monotonic_time();
  if (b->paint_count < 240) {
    if (b->last_paint) b->intervals_us[b->paint_count] = now - b->last_paint;
    b->after_paint_us[b->paint_count] = now - b->queued_at;
  }
  b->last_paint = now;
  b->paint_count++;
  GdkFrameTimings *timings = gdk_frame_clock_get_timings(clock, gdk_frame_clock_get_frame_counter(clock) - 1);
  if (timings && gdk_frame_timings_get_presentation_time(timings) > 0) b->presentation_count++;
}
static gboolean tick(gpointer data) {
  Bench *b = data;
  if (b->frame >= 120) {
    unsigned n = MIN(b->paint_count, 240);
    qsort(b->intervals_us + 1, n > 1 ? n - 1 : 0, sizeof(gint64), cmp64);
    double p50 = n > 1 ? b->intervals_us[1 + (n - 2) / 2] / 1000.0 : 0;
    double p95 = n > 1 ? b->intervals_us[1 + (n - 2) * 95 / 100] / 1000.0 : 0;
    printf("mode=%u panes=%u rows_per_pane=%u frames_requested=%u paints=%u snapshot_avg_ms=%.3f paint_interval_p50_ms=%.3f paint_interval_p95_ms=%.3f presentation_timestamps=%u\n",
      b->mode, b->pane_count, b->rows, b->frame, b->paint_count,
      b->snapshot_us / (1000.0 * MAX(b->paint_count, 1)), p50, p95, b->presentation_count);
    fflush(stdout);
    g_application_quit(G_APPLICATION(b->app));
    return G_SOURCE_REMOVE;
  }
  b->frame++;
  b->queued_at = g_get_monotonic_time();
  for (unsigned i = 0; i < b->pane_count; i++) gtk_widget_queue_draw(GTK_WIDGET(b->panes[i]));
  return G_SOURCE_CONTINUE;
}
static void activate(GtkApplication *app, Bench *b) {
  b->app = app;
  b->window = gtk_application_window_new(app);
  GtkWidget *grid = gtk_grid_new();
  for (unsigned i = 0; i < b->pane_count; i++) {
    Probe *probe = g_object_new(probe_get_type(), NULL);
    probe->bench = b; probe->rows = b->rows;
    b->panes[i] = probe;
    gtk_widget_set_size_request(GTK_WIDGET(probe), 600, b->rows * 20);
    gtk_grid_attach(GTK_GRID(grid), GTK_WIDGET(probe), i % 2, i / 2, 1, 1);
  }
  if (b->mode == 3) {
    static guint8 pixels[64 * 64 * 4];
    for (unsigned i = 0; i < sizeof pixels; i += 4) {
      pixels[i] = (i / 4) % 256; pixels[i + 1] = (i / 64) % 256;
      pixels[i + 2] = 180; pixels[i + 3] = 255;
    }
    GBytes *bytes = g_bytes_new_static(pixels, sizeof pixels);
    b->texture = gdk_memory_texture_new(64, 64, GDK_MEMORY_R8G8B8A8, bytes, 64 * 4);
    g_bytes_unref(bytes);
  }
  gtk_window_set_child(GTK_WINDOW(b->window), grid);
  gtk_window_set_default_size(GTK_WINDOW(b->window), b->pane_count == 4 ? 1200 : 600, b->rows * (b->pane_count == 4 ? 40 : 20));
  gtk_window_present(GTK_WINDOW(b->window));
  GskRenderer *renderer = gtk_native_get_renderer(GTK_NATIVE(b->window));
  printf("renderer=%s\n", renderer ? G_OBJECT_TYPE_NAME(renderer) : "none");
  GdkFrameClock *clock = gtk_widget_get_frame_clock(b->window);
  if (clock) g_signal_connect(clock, "after-paint", G_CALLBACK(after_paint), b);
  g_timeout_add(16, tick, b);
}
int main(int argc, char **argv) {
  Bench b = {0};
  b.rows = argc > 1 ? atoi(argv[1]) : 40;
  b.pane_count = argc > 2 ? atoi(argv[2]) : 1;
  b.mode = argc > 3 ? atoi(argv[3]) : 0;
  if (b.pane_count != 1 && b.pane_count != 4) return 2;
  GtkApplication *app = gtk_application_new("org.umbra.PibbleRenderSpike", G_APPLICATION_DEFAULT_FLAGS);
  g_signal_connect(app, "activate", G_CALLBACK(activate), &b);
  int result = g_application_run(G_APPLICATION(app), 1, argv);
  if (b.texture) g_object_unref(b.texture);
  g_object_unref(app);
  return result;
}
