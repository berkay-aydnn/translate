import 'dart:convert';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:window_manager/window_manager.dart';

import 'api/daemon_client.dart';
import 'main_window/main_window.dart';
import 'popup/popup.dart';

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

Future<void> main(List<String> args) async {
  final popup = args.contains('--popup');
  WidgetsFlutterBinding.ensureInitialized();
  final api = DaemonClient(resolvePort(args));
  final initial = popup
      ? api.translateSelection().then<Object>(
          (value) => value,
          onError: (Object error) => error,
        )
      : null;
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
      theme: ThemeData(colorSchemeSeed: Colors.indigo, useMaterial3: true),
      darkTheme: ThemeData(
        colorSchemeSeed: Colors.indigo,
        brightness: Brightness.dark,
        useMaterial3: true,
      ),
      home: popup
          ? TranslationPopup(api: api, initial: initial!)
          : MainWindow(api: api),
    ),
  );
}
