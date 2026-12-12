#include <pango/pangocairo.h>
#include <stdio.h>
int main(void) {
  PangoFontMap *map = pango_cairo_font_map_get_default();
  PangoContext *context = pango_font_map_create_context(map);
  PangoLayout *layout = pango_layout_new(context);
  PangoFontDescription *requested = pango_font_description_from_string("Monospace 14");
  pango_layout_set_font_description(layout, requested);
  pango_layout_set_text(layout, "ASCII 界 😀 👩‍💻 עברית", -1);
  PangoLayoutIter *iter = pango_layout_get_iter(layout);
  do {
    PangoLayoutRun *run = pango_layout_iter_get_run_readonly(iter);
    if (run && run->item && run->item->analysis.font) {
      PangoFontDescription *actual = pango_font_describe(run->item->analysis.font);
      char *name = pango_font_description_to_string(actual);
      printf("run offset=%d length=%d font=%s\n", run->item->offset, run->item->length, name);
      g_free(name);
      pango_font_description_free(actual);
    }
  } while (pango_layout_iter_next_run(iter));
  pango_layout_iter_free(iter);
  pango_font_description_free(requested);
  g_object_unref(layout);
  g_object_unref(context);
}
