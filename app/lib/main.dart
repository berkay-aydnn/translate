import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:window_manager/window_manager.dart';

import 'api/daemon_client.dart';
import 'main_window/main_window.dart';
import 'popup/popup.dart';
import 'ui/theme.dart';

int resolvePort(List<String> args) {
  int? validPort(Object? value) {
    final port = int.tryParse(value.toString());
    return port != null && port > 0 && port <= 65535 ? port : null;
  }

  for (final arg in args) {
    if (arg.startsWith('--port=')) {
      final port = validPort(arg.substring(7));
      if (port != null) return port;
    }
  }
  final home = Platform.environment['HOME'];
  if (home != null) {
    try {
      final config = jsonDecode(
        File('$home/.config/translate/config.json').readAsStringSync(),
      );
      if (config is Map) return validPort(config['port']) ?? 47321;
    } on FileSystemException {
      return 47321;
    } on FormatException {
      return 47321;
    }
  }
  return 47321;
}

/// `--tab=ad` → ana pencerenin açılış sekmesi (tepsiden "Ayarlar" gibi doğrudan açmak için).
int resolveTab(List<String> args) {
  const tabs = ['cevir', 'gecmis', 'paketler', 'eklentiler', 'ayarlar'];
  for (final arg in args) {
    if (arg.startsWith('--tab=')) {
      final i = tabs.indexOf(arg.substring(6));
      if (i >= 0) return i;
    }
  }
  return 0;
}

/// Panelin ilk isteği: `--ocr-file=` varsa seçilen bölge (ya da hata), yoksa seçili metin.
/// Dosyayı CLI bölge seçilince yazar; bir kez okunup silinir.
PopupRequest popupRequest(DaemonClient api, List<String> args) {
  const prefix = '--ocr-file=';
  final path = args.where((a) => a.startsWith(prefix)).firstOrNull?.substring(prefix.length);
  if (path == null) return (_) => api.translateSelection();
  String? text;
  Object? content;
  return (onProgress) async {
    if (text == null) {
      onProgress('Metin okunuyor…', null);
      content ??= await _readOnce(File(path));
      switch (content) {
        case {'image': final String image}:
          text = await api.ocrText(image);
        case {'error': {'code': final String code, 'message': final String message}}:
          throw DaemonException(code, message);
        default:
          throw const DaemonException('ocr_failed', 'Ekran görüntüsü alınamadı.');
      }
    }
    onProgress('Çevriliyor…', text);
    return api.translate(text!, source: 'ocr');
  };
}

Future<Object?> _readOnce(File file) async {
  // Gizli pencereyi bekleme süresi dolunca native taraf kapatır.
  while (!file.existsSync()) {
    await Future<void>.delayed(const Duration(milliseconds: 15));
  }
  try {
    final text = file.readAsStringSync();
    file.deleteSync();
    return jsonDecode(text);
  } on FileSystemException {
    return const <String, Object?>{};
  } on FormatException {
    return const <String, Object?>{};
  }
}

Future<void> main(List<String> args) async {
  final popup = args.contains('--popup');
  WidgetsFlutterBinding.ensureInitialized();
  final api = DaemonClient(resolvePort(args));
  final request = popup ? popupRequest(api, args) : null;
  final progress = PopupProgress();
  final initial = request?.call(progress.update).then<Object>(
    (value) => value,
    onError: (Object error) => error,
  );
  final title = popup ? 'Çeviri Popup' : 'Çeviri';
  if (!Platform.isLinux) {
    final window = WindowManager.instance.getCurrent();
    if (window != null) {
      window.title = title;
      final size = popup ? const Size(440, 300) : const Size(900, 640);
      window.setSize(size.toNative(), false);
      if (popup) window.setFrameless(true);
    }
  }
  runApp(
    MaterialApp(
      title: title,
      locale: const Locale('tr'),
      supportedLocales: const [Locale('tr')],
      localizationsDelegates: GlobalMaterialLocalizations.delegates,
      debugShowCheckedModeBanner: false,
      theme: AppTheme.light(),
      darkTheme: AppTheme.dark(),
      home: popup
          ? TranslationPopup(api: api, initial: initial!, request: request!, progress: progress)
          : MainWindow(api: api, initialTab: resolveTab(args)),
    ),
  );
}
