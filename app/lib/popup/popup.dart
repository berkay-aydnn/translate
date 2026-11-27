import 'dart:async';
import 'dart:io';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:window_manager/window_manager.dart';

import '../api/daemon_client.dart';
import '../languages.dart';

class TranslationPopup extends StatefulWidget {
  const TranslationPopup({super.key, required this.api, required this.initial});
  final DaemonClient api;
  final Future<Object> initial;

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
      if (event is WindowBlurredEvent && _focused && !_ocrActive) exit(0);
    });
    _focused = WindowManager.instance.getCurrent()?.isFocused ?? false;
    _retry = widget.api.translateSelection;
    unawaited(
      _translate(() async {
        final value = await widget.initial;
        if (value is Translation) return value;
        throw value;
      }, remember: false),
    );
    unawaited(_loadPlugins());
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

  Future<void> _copy() async {
    try {
      await widget.api.copy(_result!.translation);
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
    return DragToResizeArea(
      child: CallbackShortcuts(
        bindings: {
          const SingleActivator(LogicalKeyboardKey.escape): () => exit(0),
        },
        child: Focus(
          autofocus: true,
          child: Scaffold(
            body: Column(
              children: [
                SizedBox(
                  height: 2,
                  child: _busy ? const LinearProgressIndicator() : null,
                ),
                Padding(
                  padding: const EdgeInsets.fromLTRB(16, 4, 4, 0),
                  child: Row(
                    children: [
                      Text(
                        result == null
                            ? 'Çeviri'
                            : '${result.from.toUpperCase()} → ${result.to.toUpperCase()}',
                      ),
                      const SizedBox(width: 8),
                      if (result != null)
                        Tooltip(
                          message: result.fallbackReason == null
                              ? 'Çeviri motoru'
                              : 'Çevrimiçi çeviri başarısız oldu, yerel model kullanıldı.',
                          child: Chip(
                            label: Text(
                              result.engine == 'online'
                                  ? 'Çevrimiçi'
                                  : 'Çevrimdışı',
                            ),
                            visualDensity: VisualDensity.compact,
                          ),
                        ),
                      const Spacer(),
                      IconButton(
                        tooltip: 'Kapat',
                        onPressed: () => exit(0),
                        icon: const Icon(Icons.close),
                      ),
                    ],
                  ),
                ),
                Expanded(
                  child: ListView(
                    padding: const EdgeInsets.symmetric(horizontal: 16),
                    children: [
                      if (_error case final error?) ...[
                        Text(
                          errorText(error),
                          style: TextStyle(color: theme.colorScheme.error),
                        ),
                        if (error is DaemonException &&
                            error.code == 'disconnected')
                          Align(
                            alignment: Alignment.centerLeft,
                            child: TextButton(
                              onPressed: _busy
                                  ? null
                                  : () {
                                      unawaited(_loadPlugins());
                                      _translate(_retry);
                                    },
                              child: const Text('Yeniden dene'),
                            ),
                          ),
                      ],
                      Align(
                        alignment: Alignment.centerLeft,
                        child: TextButton.icon(
                          onPressed: () =>
                              setState(() => _expanded = !_expanded),
                          icon: Icon(
                            _expanded ? Icons.expand_less : Icons.expand_more,
                          ),
                          label: const Text('Kaynak metin'),
                        ),
                      ),
                      if (_expanded)
                        CallbackShortcuts(
                          bindings: {
                            const SingleActivator(
                              LogicalKeyboardKey.enter,
                            ): () {
                              if (!_busy) _submit();
                            },
                          },
                          child: TextField(
                            controller: _source,
                            enabled: !_busy,
                            keyboardType: TextInputType.multiline,
                            maxLines: 4,
                            minLines: 1,
                            decoration: const InputDecoration(
                              border: OutlineInputBorder(),
                              helperText: 'Enter ile çevir, Shift+Enter ile yeni satır ekle',
                            ),
                          ),
                        ),
                      if (result != null) ...[
                        SelectableText(
                          result.translation,
                          style: theme.textTheme.headlineSmall,
                        ),
                        for (final group in result.dictionary) ...[
                          const SizedBox(height: 8),
                          Text(
                            const {
                                  'noun': 'isim',
                                  'verb': 'fiil',
                                  'adjective': 'sıfat',
                                  'adverb': 'zarf',
                                }[group.pos] ??
                                group.pos,
                            style: theme.textTheme.titleSmall,
                          ),
                          for (final term in group.terms)
                            Text.rich(
                              TextSpan(
                                children: [
                                  TextSpan(text: term.word),
                                  if (term.synonyms.isNotEmpty)
                                    TextSpan(
                                      text: '  ${term.synonyms.join(', ')}',
                                      style: TextStyle(
                                        color:
                                            theme.colorScheme.onSurfaceVariant,
                                      ),
                                    ),
                                ],
                              ),
                            ),
                        ],
                      ],
                    ],
                  ),
                ),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 12),
                  child: Wrap(
                    spacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      TextButton(
                        onPressed: result == null || _busy ? null : _copy,
                        child: Text(_copied ? 'Kopyalandı' : 'Kopyala'),
                      ),
                      DropdownButton<String>(
                        value: _target,
                        hint: const Text('Hedef dil'),
                        items: languageItems(_target),
                        onChanged: _busy ? null : (value) => _submit(to: value),
                      ),
                      TextButton(
                        onPressed: result == null || _busy ? null : _swap,
                        child: const Text('⇄ Değiştir'),
                      ),
                      if (_ocrEnabled)
                        TextButton(
                          onPressed: _busy ? null : () => _translate(_ocr),
                          child: const Text('Ekrandan çevir'),
                        ),
                    ],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
