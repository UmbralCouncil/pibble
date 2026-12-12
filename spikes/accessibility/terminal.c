#include <gtk/gtk.h>
#include <string.h>

typedef struct { GtkWidget parent; char *text; guint caret; guint selection_start; gboolean selected; } Terminal;
typedef GtkWidgetClass TerminalClass;
static void text_iface_init(GtkAccessibleTextInterface *iface);
G_DEFINE_TYPE_WITH_CODE(Terminal, terminal, GTK_TYPE_WIDGET,
  G_IMPLEMENT_INTERFACE(GTK_TYPE_ACCESSIBLE_TEXT, text_iface_init))
static guint length(Terminal *t) { return g_utf8_strlen(t->text, -1); }
static GBytes *contents(GtkAccessibleText *obj, guint start, guint end) {
  Terminal *t = (Terminal *)obj;
  guint len = length(t);
  start = MIN(start, len); end = end == G_MAXUINT ? len : MIN(end, len);
  if (end < start) end = start;
  const char *a = g_utf8_offset_to_pointer(t->text, start);
  const char *b = g_utf8_offset_to_pointer(t->text, end);
  return g_bytes_new(a, b-a);
}
static GBytes *contents_at(GtkAccessibleText *obj, guint offset, GtkAccessibleTextGranularity granularity, guint *start, guint *end) {
  Terminal *t = (Terminal *)obj;
  guint len = length(t);
  offset = MIN(offset, len);
  const char *at = g_utf8_offset_to_pointer(t->text, offset);
  const char *a = at, *b = at;
  if (granularity == GTK_ACCESSIBLE_TEXT_GRANULARITY_LINE) {
    while (a > t->text && a[-1] != '\n') a--;
    while (*b && *b != '\n') b++;
  } else {
    if (*b) b = g_utf8_next_char(b);
  }
  *start = g_utf8_pointer_to_offset(t->text, a);
  *end = g_utf8_pointer_to_offset(t->text, b);
  return g_bytes_new(a, b-a);
}
static guint caret(GtkAccessibleText *obj) { return ((Terminal *)obj)->caret; }
static gboolean selection(GtkAccessibleText *obj, gsize *count, GtkAccessibleTextRange **ranges) {
  Terminal *t = (Terminal *)obj;
  if (!t->selected) return FALSE;
  *count = 1;
  *ranges = g_new0(GtkAccessibleTextRange, 1);
  (*ranges)[0].start = MIN(t->selection_start, t->caret);
  (*ranges)[0].length = MAX(t->selection_start, t->caret) - (*ranges)[0].start;
  return TRUE;
}
static void text_iface_init(GtkAccessibleTextInterface *iface) {
  iface->get_contents = contents;
  iface->get_contents_at = contents_at;
  iface->get_caret_position = caret;
  iface->get_selection = selection;
}
static gboolean key(GtkEventControllerKey *controller, guint keyval, guint keycode, GdkModifierType mods, gpointer data) {
  Terminal *t = data;
  if (keyval != GDK_KEY_Left && keyval != GDK_KEY_Right && keyval != GDK_KEY_Page_Up) return FALSE;
  if (!(mods & GDK_SHIFT_MASK)) t->selected = FALSE;
  else if (!t->selected) { t->selection_start = t->caret; t->selected = TRUE; }
  if (keyval == GDK_KEY_Left && t->caret) t->caret--;
  if (keyval == GDK_KEY_Right && t->caret < length(t)) t->caret++;
  if (keyval == GDK_KEY_Page_Up) {
    const char *at = g_utf8_offset_to_pointer(t->text, t->caret);
    while (at > t->text && at[-1] != '\n') at--;
    if (at > t->text) at--;
    while (at > t->text && at[-1] != '\n') at--;
    t->caret = g_utf8_pointer_to_offset(t->text, at);
    const char *end = strchr(at, '\n');
    char *line = g_strndup(at, end ? (gsize)(end - at) : strlen(at));
    gtk_accessible_announce(GTK_ACCESSIBLE(t), line, GTK_ACCESSIBLE_ANNOUNCEMENT_PRIORITY_MEDIUM);
    g_free(line);
  }
  gtk_accessible_text_update_caret_position(GTK_ACCESSIBLE_TEXT(t));
  gtk_accessible_text_update_selection_bound(GTK_ACCESSIBLE_TEXT(t));
  return TRUE;
}
static void snapshot(GtkWidget *widget, GtkSnapshot *snapshot) {
  Terminal *t = (Terminal *)widget;
  GdkRGBA color = {1,1,1,1};
  PangoLayout *layout = gtk_widget_create_pango_layout(widget, t->text);
  gtk_snapshot_append_layout(snapshot, layout, &color);
  g_object_unref(layout);
}
static void terminal_finalize(GObject *obj) { g_free(((Terminal *)obj)->text); G_OBJECT_CLASS(terminal_parent_class)->finalize(obj); }
static void terminal_class_init(TerminalClass *klass) {
  GTK_WIDGET_CLASS(klass)->snapshot = snapshot;
  gtk_widget_class_set_accessible_role(klass, GTK_ACCESSIBLE_ROLE_TERMINAL);
  G_OBJECT_CLASS(klass)->finalize = terminal_finalize;
}
static void terminal_init(Terminal *t) {
  t->text = g_strdup("history: first command\nhistory: second command\ncurrent: café 世界 😀");
  t->caret = length(t);
  gtk_widget_set_focusable(GTK_WIDGET(t), TRUE);
  GtkEventController *controller = gtk_event_controller_key_new();
  g_signal_connect(controller, "key-pressed", G_CALLBACK(key), t);
  gtk_widget_add_controller(GTK_WIDGET(t), controller);
}
static gboolean change(gpointer data) {
  Terminal *t = data;
  guint old = length(t);
  char *next = g_strconcat(t->text, "\nnew output", NULL);
  g_free(t->text); t->text = next; t->caret = length(t);
  gtk_accessible_text_update_contents(GTK_ACCESSIBLE_TEXT(t), GTK_ACCESSIBLE_TEXT_CONTENT_CHANGE_INSERT, old, t->caret);
  gtk_accessible_text_update_caret_position(GTK_ACCESSIBLE_TEXT(t));
  gtk_widget_queue_draw(GTK_WIDGET(t));
  return G_SOURCE_REMOVE;
}
static gboolean navigate_history(gpointer data) {
  Terminal *t = data;
  key(NULL, GDK_KEY_Page_Up, 0, 0, t);
  key(NULL, GDK_KEY_Page_Up, 0, 0, t);
  return G_SOURCE_REMOVE;
}
static gboolean select_history(gpointer data) {
  Terminal *t = data;
  key(NULL, GDK_KEY_Left, 0, GDK_SHIFT_MASK, t);
  return G_SOURCE_REMOVE;
}
static gboolean focus_pane(gpointer data) {
  gtk_widget_grab_focus(GTK_WIDGET(data));
  return G_SOURCE_REMOVE;
}
static void activate(GtkApplication *app, gpointer user_data) {
  GtkWidget *window = gtk_application_window_new(app);
  Terminal *t = g_object_new(terminal_get_type(), NULL);
  gtk_accessible_update_property(GTK_ACCESSIBLE(t), GTK_ACCESSIBLE_PROPERTY_LABEL, "Pibble test terminal", -1);
  gtk_window_set_title(GTK_WINDOW(window), "Pibble AT-SPI spike");
  GtkWidget *box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 12);
  gtk_widget_set_hexpand(GTK_WIDGET(t), TRUE);
  gtk_box_append(GTK_BOX(box), GTK_WIDGET(t));
  if (GPOINTER_TO_INT(user_data)) {
    Terminal *second = g_object_new(terminal_get_type(), NULL);
    gtk_accessible_update_property(GTK_ACCESSIBLE(second), GTK_ACCESSIBLE_PROPERTY_LABEL, "Pibble second terminal", -1);
    gtk_widget_set_hexpand(GTK_WIDGET(second), TRUE);
    gtk_box_append(GTK_BOX(box), GTK_WIDGET(second));
    g_timeout_add_seconds(8, focus_pane, second);
  }
  gtk_window_set_child(GTK_WINDOW(window), box);
  gtk_window_set_default_size(GTK_WINDOW(window), 600, 200);
  gtk_window_present(GTK_WINDOW(window));
  gtk_widget_grab_focus(GTK_WIDGET(t));
  g_timeout_add_seconds(2, change, t);
  g_timeout_add_seconds(4, navigate_history, t);
  g_timeout_add_seconds(6, select_history, t);
  g_timeout_add_seconds(15, (GSourceFunc)g_application_quit, app);
}
int main(int argc, char **argv) {
  GtkApplication *app = gtk_application_new("org.umbra.PibbleAccessibilitySpike", G_APPLICATION_DEFAULT_FLAGS);
  g_signal_connect(app, "activate", G_CALLBACK(activate), GINT_TO_POINTER(argc > 1));
  int result = g_application_run(G_APPLICATION(app), 1, argv);
  g_object_unref(app);
  return result;
}
