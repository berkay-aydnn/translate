import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

import '../api/daemon_client.dart';
import '../ui/widgets.dart';

List<String> mainWindowArgs(int port, String tab) => ['--port=$port', '--tab=$tab'];

/// Ana pencereyi ayrı süreç olarak açar ve popup'ı kapatır
/// (`translate-cli open` ile aynı ikili ve argümanlar).
Future<void> _openMainWindow(int port, String tab) async {
  await Process.start(
    Platform.resolvedExecutable,
    mainWindowArgs(port, tab),
    mode: ProcessStartMode.detached,
  );
  exit(0);
}

typedef PopupRequest = Future<Translation> Function(void Function(String status, String? text) onProgress);

/// İlk isteğin aşaması; okunan metin çeviriyi beklemeden gösterilir.
class PopupProgress extends ChangeNotifier {
  String status = 'Çevriliyor…';
  String? text;

  void update(String status, String? text) {
    this.status = status;
    this.text = text;
    notifyListeners();
  }
}

class TranslationPopup extends StatefulWidget {
  const TranslationPopup({super.key, required this.api, required this.initial, required this.request, required this.progress});
  final DaemonClient api;
  final Future<Object> initial;

  /// "Yeniden dene" ile tekrarlanacak ilk istek.
  final PopupRequest request;
  final PopupProgress progress;

  @override
  State<TranslationPopup> createState() => _TranslationPopupState();
}

class _TranslationPopupState extends State<TranslationPopup> {
  final _source = TextEditingController();
  Translation? _result;
  String? _target;
  Object? _error;
  late Future<Translation> Function() _retry;
  bool _busy = true, _expanded = false, _ocrEnabled = false;
  bool _ocrActive = false, _focused = false, _copied = false;
  Timer? _copyFeedback;
  late final ListenerId _windowEvents;

  @override
  void initState() {
    super.initState();
    _windowEvents = WindowManager.instance.addListener((event) {
      if (event is WindowFocusedEvent) _focused = true;
      if (event is WindowBlurredEvent && _focused && !_ocrActive && !_opening) exit(0);
    });
    _focused = WindowManager.instance.getCurrent()?.isFocused ?? false;
    _retry = () => widget.request(widget.progress.update);
    widget.progress.addListener(_onProgress);
    _onProgress();
    unawaited(
      _translate(() async {
        final value = await widget.initial;
        if (value is Translation) return value;
        throw value;
      }, remember: false),
    );
    unawaited(_loadPlugins());
  }

  void _onProgress() {
    if (widget.progress.text case final text?) _source.text = text;
    if (mounted) setState(() {});
  }

  Future<void> _loadPlugins() async {
    try {
      final plugins = await widget.api.plugins();
      if (mounted) {
        setState(
          () => _ocrEnabled = plugins.any((p) => p.name == 'ocr' && p.enabled),
        );
      }
    } catch (_) {
      // Çeviri hatası kendi isteğinin sonucundan gösterilir.
    }
  }

  @override
  void dispose() {
    WindowManager.instance.removeListener(_windowEvents);
    widget.progress.removeListener(_onProgress);
    _copyFeedback?.cancel();
    _source.dispose();
    widget.api.close();
    super.dispose();
  }

  Future<void> _translate(
    Future<Translation> Function() request, {
    bool remember = true,
  }) async {
    if (remember) _retry = request;
    setState(() {
      _busy = true;
      _error = null;
      _copied = false;
    });
    try {
      final result = await request();
      if (!mounted) return;
      setState(() {
        _result = result;
        _target = result.to;
        if (_source.text != result.text) _source.text = result.text;
      });
    } catch (error) {
      if (mounted) setState(() => _error = error);
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  void _submit({String? to}) {
    final text = _source.text;
    final target = to ?? _target;
    if (text.trim().isEmpty) {
      if (to != null) setState(() => _target = to);
      return;
    }
    _translate(() => widget.api.translate(text, to: target));
  }

  void _swap() {
    final result = _result!;
    _translate(
      () => widget.api.translate(
        result.translation,
        from: result.to,
        to: result.from,
      ),
    );
  }

  Future<Translation> _ocr() async {
    _ocrActive = true;
    try {
      return await widget.api.ocr(to: _target);
    } finally {
      if (mounted) WindowManager.instance.getCurrent()?.focus();
      _ocrActive = false;
    }
  }

  /// Ana pencere başlatılırken gelen odak kaybı popup'ı erken kapatmasın.
  bool _opening = false;

  Future<void> _openMain(String tab) async {
    if (_opening) return;
    _opening = true;
    try {
      await _openMainWindow(widget.api.port, tab);
    } on ProcessException {
      _opening = false;
      if (mounted) {
        setState(() => _error = const DaemonException('open_failed', 'Ana pencere açılamadı.'));
      }
    }
  }

  Future<void> _copy() => _copyText(_result!.translation);

  Future<void> _copyText(String text) async {
    try {
      await widget.api.copy(text);
      if (!mounted) return;
      setState(() => _copied = true);
      _copyFeedback?.cancel();
      _copyFeedback = Timer(const Duration(seconds: 2), () {
        if (mounted) setState(() => _copied = false);
      });
    } catch (error) {
      if (mounted) setState(() => _error = error);
    }
  }

  @override
  Widget build(BuildContext context) {
    final result = _result;
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final sourceLang = result?.from;

    return DragToResizeArea(
      child: CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.escape): () => exit(0),
          const SingleActivator(LogicalKeyboardKey.keyC, control: true, shift: true): () {
            if (result != null && !_busy) _copy();
          },
        },
        child: Focus(
          autofocus: true,
          child: Scaffold(
            backgroundColor: scheme.surfaceContainerLow,
            body: DecoratedBox(
              // Çerçevesiz pencerenin kenarı: arka plandan ayrışsın.
              position: DecorationPosition.foreground,
              decoration: BoxDecoration(border: Border.all(color: scheme.outlineVariant)),
              child: Column(
                children: [
                  // Başlık: sürükleyerek taşınır.
                  DragToMoveArea(
                    child: Padding(
                      padding: const EdgeInsets.fromLTRB(10, 8, 6, 4),
                      child: Row(
                        children: [
                          Padding(
                            padding: const EdgeInsets.symmetric(horizontal: 6),
                            child: Text(
                              sourceLang == null ? 'Çeviri' : languageName(sourceLang),
                              style: TextStyle(fontSize: 13, fontWeight: FontWeight.w600, color: scheme.onSurfaceVariant),
                            ),
                          ),
                          IconButton(
                            tooltip: 'Yönü değiştir',
                            onPressed: result == null || _busy ? null : _swap,
                            icon: const Icon(Icons.swap_horiz, size: 18),
                            visualDensity: VisualDensity.compact,
                          ),
                          LanguageButton(
                            value: _target,
                            dense: true,
                            enabled: !_busy,
                            onChanged: (value) => _submit(to: value),
                          ),
                          const Spacer(),
                          if (result != null) EngineBadge(online: result.engine == 'online', reason: result.fallbackReason),
                          const SizedBox(width: 4),
                          IconButton(
                            tooltip: 'Kapat (Esc)',
                            onPressed: () => exit(0),
                            icon: const Icon(Icons.close, size: 18),
                            visualDensity: VisualDensity.compact,
                          ),
                        ],
                      ),
                    ),
                  ),
                  SizedBox(height: 2, child: _busy ? const LinearProgressIndicator() : null),
                  Expanded(
                    child: ListView(
                      padding: const EdgeInsets.fromLTRB(16, 6, 16, 12),
                      children: [
                        if (_error case final error?)
                          PopupErrorBox(
                            error: error,
                            onRetry: _busy
                                ? null
                                : () {
                                    unawaited(_loadPlugins());
                                    _translate(_retry);
                                  },
                            onOpen: _openMain,
                          ),
                        _sourceView(theme),
                        if (_busy && result == null)
                          Padding(
                            padding: const EdgeInsets.only(top: 10),
                            child: Text(
                              widget.progress.status,
                              style: TextStyle(fontSize: 15, color: scheme.onSurfaceVariant),
                            ),
                          ),
                        if (result != null) ...[
                          const SizedBox(height: 10),
                          SelectableText(
                            result.translation,
                            style: theme.textTheme.titleLarge?.copyWith(fontSize: 19, height: 1.4, fontWeight: FontWeight.w500),
                          ),
                          if (result.dictionary.isNotEmpty) DictionaryView(groups: result.dictionary, onCopy: _copyText),
                        ],
                      ],
                    ),
                  ),
                  Container(
                    padding: const EdgeInsets.fromLTRB(8, 6, 12, 8),
                    decoration: BoxDecoration(border: Border(top: BorderSide(color: scheme.outlineVariant))),
                    child: Row(
                      children: [
                        TextButton.icon(
                          onPressed: result == null || _busy ? null : _copy,
                          icon: Icon(_copied ? Icons.check : Icons.content_copy_outlined, size: 17),
                          label: Text(_copied ? 'Kopyalandı' : 'Kopyala'),
                        ),
                        if (_ocrEnabled)
                          TextButton.icon(
                            onPressed: _busy ? null : () => _translate(_ocr),
                            icon: const Icon(Icons.crop_free, size: 17),
                            label: const Text('Ekrandan'),
                          ),
                        const Spacer(),
                        Text('Esc ile kapat', style: TextStyle(fontSize: 11, color: scheme.onSurfaceVariant)),
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  /// Kaynak metin: varsayılan olarak iki satırlık silik özet; tıklanınca düzenlenebilir alana dönüşür.
  Widget _sourceView(ThemeData theme) {
    final scheme = theme.colorScheme;
    if (_expanded) {
      return CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.enter): () {
            if (!_busy) _submit();
          },
        },
        child: TextField(
          controller: _source,
          enabled: !_busy,
          autofocus: true,
          keyboardType: TextInputType.multiline,
          maxLines: 4,
          minLines: 1,
          style: const TextStyle(fontSize: 14),
          decoration: const InputDecoration(hintText: 'Çevrilecek metin', helperText: 'Enter: çevir · Shift+Enter: yeni satır'),
        ),
      );
    }
    final text = _source.text;
    if (text.isEmpty) return const SizedBox.shrink();
    return InkWell(
      borderRadius: BorderRadius.circular(8),
      onTap: () => setState(() => _expanded = true),
      child: Tooltip(
        message: 'Düzenlemek için tıklayın',
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 4),
          child: Text(
            text,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontSize: 13, height: 1.4, color: scheme.onSurfaceVariant),
          ),
        ),
      ),
    );
  }
}

class PopupErrorBox extends StatelessWidget {
  const PopupErrorBox({super.key, required this.error, required this.onRetry, required this.onOpen});
  final Object error;
  final VoidCallback? onRetry;

  /// Ana pencereyi verilen `--tab=` adıyla açar.
  final ValueChanged<String> onOpen;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final hint = errorHint(error);
    final disconnected = switch (error) {
      DaemonException(code: 'disconnected') => true,
      _ => false,
    };
    return Container(
      margin: const EdgeInsets.only(bottom: 8),
      padding: const EdgeInsets.fromLTRB(12, 10, 6, 10),
      decoration: BoxDecoration(color: scheme.errorContainer.withValues(alpha: 0.6), borderRadius: BorderRadius.circular(10)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.end,
        children: [
          Row(
            children: [
              Icon(Icons.error_outline, size: 18, color: scheme.onErrorContainer),
              const SizedBox(width: 8),
              Expanded(child: Text(hint?.message ?? errorText(error), style: TextStyle(color: scheme.onErrorContainer, fontSize: 13))),
              if (disconnected)
                TextButton(onPressed: onRetry, child: const Text('Yeniden dene')),
            ],
          ),
          if (hint != null)
            TextButton(onPressed: () => onOpen(hint.tabName), child: Text(hint.action)),
        ],
      ),
    );
  }
}
