#include "my_application.h"

#include <flutter_linux/flutter_linux.h>

#include <glib/gstdio.h>
#include <unistd.h>

#include "flutter/generated_plugin_registrant.h"

struct _MyApplication {
  GtkApplication parent_instance;
  char** dart_entrypoint_arguments;
  // Ekrandan çeviride pencere, bu dosya oluşana dek (bölge seçilene dek) gizlidir.
  gchar* show_file;
  pid_t parent;
  gint64 deadline;
};

G_DEFINE_TYPE(MyApplication, my_application, GTK_TYPE_APPLICATION)

static gboolean wait_for_show_cb(gpointer data) {
  MyApplication* self = MY_APPLICATION(data);
  GList* windows = gtk_application_get_windows(GTK_APPLICATION(self));
  if (windows != nullptr && g_unlink(self->show_file) == 0) {
    gtk_window_present(GTK_WINDOW(windows->data));
    g_object_unref(self);
    return G_SOURCE_REMOVE;
  }
  // Komut satırı aracı ölürse gizli süreç geride kalmasın.
  if (windows == nullptr || getppid() != self->parent ||
      g_get_monotonic_time() > self->deadline) {
    // Araç dosyayı yazıp hemen çıkmış olabilir.
    if (windows != nullptr && g_unlink(self->show_file) == 0) {
      gtk_window_present(GTK_WINDOW(windows->data));
    } else {
      _exit(0);
    }
    g_object_unref(self);
    return G_SOURCE_REMOVE;
  }
  return G_SOURCE_CONTINUE;
}

// Pencereyi ilk Flutter karesi hazır olduğunda göster.
static void first_frame_cb(MyApplication* self, FlView* view) {
  if (self->show_file == nullptr) {
    gtk_widget_show(gtk_widget_get_toplevel(GTK_WIDGET(view)));
    return;
  }
  g_object_ref(self);
  g_timeout_add(15, wait_for_show_cb, self);
}

// Pencere simgesi: temada uygulama simgesi yoksa (paket kurulmadan, doğrudan
// derleme klasöründen çalıştırma) bundle içindeki PNG kullanılır.
// Wayland'de simge yine app_id ile eşleşen .desktop dosyasından gelir.
static void set_window_icon() {
  if (gtk_icon_theme_has_icon(gtk_icon_theme_get_default(), APPLICATION_ID)) {
    gtk_window_set_default_icon_name(APPLICATION_ID);
    return;
  }
  g_autofree gchar* executable = g_file_read_link("/proc/self/exe", nullptr);
  if (executable == nullptr) return;
  g_autofree gchar* directory = g_path_get_dirname(executable);
  g_autofree gchar* icon = g_build_filename(
      directory, "data", APPLICATION_ID ".png", nullptr);
  g_autoptr(GError) error = nullptr;
  if (!gtk_window_set_default_icon_from_file(icon, &error)) {
    g_warning("Pencere simgesi yüklenemedi: %s", error->message);
  }
}

// Uygulama penceresini oluştur.
static void my_application_activate(GApplication* application) {
  MyApplication* self = MY_APPLICATION(application);

  for (char** arg = self->dart_entrypoint_arguments; *arg != nullptr; arg++) {
    if (g_str_has_prefix(*arg, "--ocr-file=")) {
      self->show_file = g_strconcat(*arg + strlen("--ocr-file="), ".show", nullptr);
      self->parent = getppid();
      self->deadline = g_get_monotonic_time() + 135 * G_TIME_SPAN_SECOND;
    }
  }

  set_window_icon();
  GtkWindow* window =
      GTK_WINDOW(gtk_application_window_new(GTK_APPLICATION(application)));
  bool popup = g_strv_contains(
      const_cast<const gchar* const*>(self->dart_entrypoint_arguments), "--popup");
  gtk_window_set_default_size(window, popup ? 440 : 900, popup ? 300 : 640);
  gtk_widget_set_size_request(GTK_WIDGET(window), popup ? 330 : 620,
                              popup ? 220 : 420);
  gtk_window_set_title(window, popup ? "Çeviri Popup" : "Çeviri");
  gtk_window_set_decorated(window, !popup);

  g_autoptr(FlDartProject) project = fl_dart_project_new();
  fl_dart_project_set_dart_entrypoint_arguments(
      project, self->dart_entrypoint_arguments);

  FlView* view = fl_view_new(project);
  GdkRGBA background_color;
  gdk_rgba_parse(&background_color, "#000000");
  fl_view_set_background_color(view, &background_color);
  gtk_widget_show(GTK_WIDGET(view));
  gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(view));

  // İlk kareyi oluşturmak için Flutter görünümünü hazırla.
  g_signal_connect_swapped(view, "first-frame", G_CALLBACK(first_frame_cb),
                           self);
  gtk_widget_realize(GTK_WIDGET(view));

  fl_register_plugins(FL_PLUGIN_REGISTRY(view));

  gtk_widget_grab_focus(GTK_WIDGET(view));
}

// Komut satırı argümanlarını Flutter’a aktar.
static gboolean my_application_local_command_line(GApplication* application,
                                                  gchar*** arguments,
                                                  int* exit_status) {
  MyApplication* self = MY_APPLICATION(application);
  // İlk argüman çalıştırılabilir dosyanın adıdır.
  self->dart_entrypoint_arguments = g_strdupv(*arguments + 1);

  g_autoptr(GError) error = nullptr;
  if (!g_application_register(application, nullptr, &error)) {
    g_warning("Uygulama kaydedilemedi: %s", error->message);
    *exit_status = 1;
    return TRUE;
  }

  g_application_activate(application);
  *exit_status = 0;

  return TRUE;
}

// Argümanları serbest bırak.
static void my_application_dispose(GObject* object) {
  MyApplication* self = MY_APPLICATION(object);
  g_clear_pointer(&self->show_file, g_free);
  g_clear_pointer(&self->dart_entrypoint_arguments, g_strfreev);
  G_OBJECT_CLASS(my_application_parent_class)->dispose(object);
}

static void my_application_class_init(MyApplicationClass* klass) {
  G_APPLICATION_CLASS(klass)->activate = my_application_activate;
  G_APPLICATION_CLASS(klass)->local_command_line =
      my_application_local_command_line;
  G_OBJECT_CLASS(klass)->dispose = my_application_dispose;
}

static void my_application_init(MyApplication* self) {}

MyApplication* my_application_new() {
  // Masaüstü ortamının pencereyi uygulama kimliğiyle tanımasını sağla.
  g_set_prgname(APPLICATION_ID);
  // Görev yöneticisi ve pencere listelerinde görünen ad.
  g_set_application_name("Çeviri");

  return MY_APPLICATION(g_object_new(my_application_get_type(),
                                     "application-id", APPLICATION_ID, "flags",
                                     G_APPLICATION_NON_UNIQUE, nullptr));
}
