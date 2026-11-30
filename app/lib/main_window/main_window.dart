import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../api/daemon_client.dart';
import '../ui/theme.dart';
import '../ui/widgets.dart';
import 'ocr_card.dart';
import 'onboarding.dart';
import 'settings.dart';

class MainWindow extends StatefulWidget {
  const MainWindow({super.key, required this.api, this.initialTab = 0});
  final DaemonClient api;

  /// --tab=<çevir|geçmiş|paketler|eklentiler|ayarlar> ile açılış sekmesi.
  final int initialTab;

  @override
  State<MainWindow> createState() => _MainWindowState();
}

class _MainWindowState extends State<MainWindow> {
  final _text = TextEditingController();
  final _search = TextEditingController();
  final _ocrLanguages = TextEditingController();
  final _packActions = <String>{};
  final _pluginActions = <String>{};
  final _progress = <String, PackProgress>{};
  final _errors = <int, String>{};
  StreamSubscription<DaemonEvent>? _events;
  Timer? _reconnect;
  int _tab = 0,
      _historyRevision = 0,
      _configRevision = 0,
      _packRevision = 0,
      _pluginRevision = 0,
      _shortcutRevision = 0,
      _ocrRevision = 0;
  OcrLanguages? _ocr;
  String? _ocrError;
  bool _ocrUnsupported = false;
  ShortcutState? _shortcuts;
  String? _shortcutsError;
  bool _focusShortcuts = false;
  String _source = 'auto';
  String? _target;
  Translation? _translation;
  DaemonConfig? _config;
  DaemonStatus? _status;
  List<HistoryItem> _history = [];
  List<LanguagePack> _installed = [];
  List<LanguagePack>? _catalog;
  List<PluginInfo> _plugins = [];
  bool _translating = false, _loadingCatalog = false, _clearing = false;
  String? _catalogError;
  final _setup = PackSetup();
  final _translateKey = GlobalKey();
  bool _packsLoaded = false, _welcomeDismissed = false;
  String? _first, _second;
  Object? _translateError;

  DaemonClient get api => widget.api;

  @override
  void initState() {
    super.initState();
    _tab = widget.initialTab;
    _loadConfig();
    _loadStatus();
    _connect();
    _loadTab(_tab);
  }

  void _connect() {
    _events = api.events().listen(
      _onEvent,
      onError: (Object _) => _scheduleReconnect(),
      onDone: _scheduleReconnect,
      cancelOnError: true,
    );
  }

  void _scheduleReconnect() {
    if (!mounted) return;
    _reconnect?.cancel();
    _reconnect = Timer(const Duration(seconds: 2), _connect);
  }

  void _onEvent(DaemonEvent event) {
    switch (event.name) {
      case 'hello':
        _loadConfig();
        // Bağlantı yenilenince alınamamış katalog yeniden denenir.
        if (_catalog == null) _catalogError = null;
        _loadTab(_tab);
        if (_tab != 2) _loadPacks();
      case 'translation' || 'history':
        _loadHistory();
      case 'config':
        _configRevision++;
        _acceptConfig(DaemonConfig.fromJson(event.data));
        if (_tab == 4) _loadStatus();
      case 'packs':
        _packRevision++;
        setState(() => _acceptPacks(readPacks(event.data)));
        _loadWelcomeCatalog();
      case 'pack-progress':
        final progress = readProgress(event.data);
        setState(() => _progress[progress.id] = progress);
      case 'shortcuts':
        _shortcutRevision++;
        _acceptShortcuts(readShortcuts(event.data));
      case 'plugins':
        _pluginRevision++;
        _acceptPlugins(readPlugins(event.data));
    }
  }

  @override
  void dispose() {
    _reconnect?.cancel();
    unawaited(_events?.cancel());
    api.close();
    _text.dispose();
    _search.dispose();
    _ocrLanguages.dispose();
    super.dispose();
  }

  void _notice(String message) {
    ScaffoldMessenger.of(context)
      ..hideCurrentSnackBar()
      ..showSnackBar(SnackBar(content: Text(message)));
  }

  Future<void> _load<T>(
    int tab,
    Future<T> Function() request,
    void Function(T) accept,
  ) async {
    if (_errors.containsKey(tab)) setState(() => _errors.remove(tab));
    try {
      final value = await request();
      if (mounted) accept(value);
    } catch (error) {
      if (mounted) setState(() => _errors[tab] = errorText(error));
    }
  }

  void _acceptConfig(DaemonConfig config) => setState(() {
    _config = config;
    _errors.remove(4);
  });

  Future<void> _loadConfig() {
    final revision = ++_configRevision;
    return _load(4, api.config, (value) {
      if (revision == _configRevision) _acceptConfig(value);
    });
  }

  Future<void> _loadStatus() =>
      _load(4, api.status, (value) => setState(() => _status = value));

  Future<void> _loadHistory() {
    final revision = ++_historyRevision;
    return _load(1, api.history, (items) {
      if (revision == _historyRevision) setState(() => _history = items);
    });
  }

  void _acceptPacks(PackState packs) {
    _packsLoaded = true;
    _installed = packs.installed;
    _progress
      ..clear()
      ..addEntries(packs.installing.map((p) => MapEntry(p.id, p)));
    _errors.remove(2);
  }

  Future<void> _loadPacks() {
    final revision = ++_packRevision;
    return _load(2, api.packs, (value) {
      if (revision != _packRevision) return;
      setState(() => _acceptPacks(value));
      _loadWelcomeCatalog();
    });
  }

  /// Karşılama kartı için katalog; başarısızsa kullanıcı yeniden dener.
  void _loadWelcomeCatalog() {
    if (_installed.isEmpty && !_welcomeDismissed && _catalog == null && _catalogError == null) {
      _loadCatalog();
    }
  }

  String get _firstLanguage => _first ?? _config?.targetLanguage ?? 'tr';
  String get _secondLanguage => _second ?? _config?.alternateLanguage ?? 'en';

  PackPlan? get _plan => switch (_catalog) {
    final catalog? => planPacks(_firstLanguage, _secondLanguage, catalog, _installed),
    null => null,
  };

  bool get _showWelcome =>
      !_welcomeDismissed &&
      _packsLoaded &&
      (_installed.isEmpty || _setup.running || (_setup.started && (_plan?.download.isNotEmpty ?? false)));

  void _chooseLanguage({String? first, String? second}) => setState(() {
    _first = first ?? _firstLanguage;
    _second = second ?? _secondLanguage;
    _setup.reset();
  });

  Future<void> _downloadWelcomePacks() async {
    final plan = _plan;
    if (_setup.running || plan == null || plan.download.isEmpty) return;
    final first = _firstLanguage, second = _secondLanguage;
    setState(() {
      _setup.reset();
      _setup.started = _setup.running = true;
      _setup.queue = plan.download;
      // İndirme sürerken ayar olayları seçimi değiştirmesin.
      _first = first;
      _second = second;
    });
    try {
      final changes = <String, dynamic>{
        if (first != (_config?.targetLanguage ?? 'tr')) 'targetLanguage': first,
        if (second != (_config?.alternateLanguage ?? 'en')) 'alternateLanguage': second,
      };
      if (changes.isNotEmpty) {
        try {
          final config = await api.updateConfig(changes);
          if (!mounted) return;
          _configRevision++;
          _acceptConfig(config);
        } catch (error) {
          if (mounted) _setup.error = 'Dil ayarı kaydedilemedi: ${errorText(error)}';
          return;
        }
      }
      for (final pack in plan.download) {
        if (!mounted) return;
        setState(() => _setup.current = pack.id);
        try {
          await api.installPack(pack);
          _setup.done.add(pack.id);
        } catch (error) {
          _setup.failed[pack.id] = errorText(error);
        }
        if (!mounted) return;
        await _loadPacks();
      }
    } finally {
      if (mounted) {
        setState(() {
          _setup.running = false;
          _setup.current = null;
        });
      }
    }
  }

  Future<void> _loadCatalog({bool refresh = false}) async {
    if (_loadingCatalog) return;
    setState(() {
      _loadingCatalog = true;
      _catalogError = null;
    });
    try {
      final value = await api.catalog(refresh: refresh);
      if (mounted) setState(() => _catalog = value);
    } catch (error) {
      if (mounted) setState(() => _catalogError = errorText(error));
    } finally {
      if (mounted) setState(() => _loadingCatalog = false);
    }
  }

  void _acceptPlugins(List<PluginInfo> plugins) {
    final oldOcr = _plugins.where((p) => p.name == 'ocr').firstOrNull;
    final newOcr = plugins.where((p) => p.name == 'ocr').firstOrNull;
    if (newOcr != null &&
        (oldOcr == null || _ocrLanguages.text == oldOcr.languages)) {
      _ocrLanguages.text = newOcr.languages;
    }
    setState(() {
      _plugins = plugins;
      _errors.remove(3);
    });
  }

  Future<void> _loadPlugins() {
    final revision = ++_pluginRevision;
    return _load(3, api.plugins, (value) {
      if (revision == _pluginRevision) _acceptPlugins(value);
    });
  }

  void _acceptShortcuts(ShortcutState state) => setState(() {
    _shortcuts = state;
    _shortcutsError = null;
  });

  Future<void> _loadShortcuts() async {
    final revision = ++_shortcutRevision;
    try {
      final state = await api.shortcuts();
      if (mounted && revision == _shortcutRevision) _acceptShortcuts(state);
    } catch (error) {
      if (!mounted || revision != _shortcutRevision) return;
      if (error is DaemonException && error.code == 'not_found') {
        _acceptShortcuts((
          supported: false,
          desktop: 'other',
          reason: 'Çalışan daemon eski: kısayolları buradan değiştirmek için daemon\'ı güncelleyin.',
          items: const [],
        ));
      } else {
        setState(() => _shortcutsError = errorText(error));
      }
    }
  }

  Future<void> _loadOcrLanguages() async {
    final revision = ++_ocrRevision;
    try {
      final value = await api.ocrLanguages();
      if (mounted && revision == _ocrRevision) {
        setState(() {
          _ocr = value;
          _ocrError = null;
          _ocrUnsupported = false;
        });
      }
    } catch (error) {
      if (!mounted || revision != _ocrRevision) return;
      setState(() {
        if (error is DaemonException && error.code == 'not_found') {
          _ocrUnsupported = true;
        } else {
          _ocrError = errorText(error);
        }
      });
    }
  }

  void _showShortcuts() {
    _focusShortcuts = true;
    _openTab(4);
  }

  void _loadTab(int tab) {
    switch (tab) {
      case 0:
        _loadPacks();
      case 1:
        _loadHistory();
      case 2:
        _loadPacks();
        if (_catalog == null) _loadCatalog();
      case 3:
        _loadPlugins();
        _loadShortcuts();
        _loadOcrLanguages();
      case 4:
        _loadConfig();
        _loadStatus();
        _loadShortcuts();
    }
  }

  Future<void> _translate() async {
    if (_translating || _text.text.trim().isEmpty) return;
    setState(() {
      _translating = true;
      _errors.remove(0);
      _translateError = null;
    });
    try {
      final result = await api.translate(
        _text.text,
        from: _source,
        to: _target,
      );
      if (mounted) setState(() => _translation = result);
    } catch (error) {
      if (mounted) {
        setState(() {
          _translateError = error;
          _errors[0] = errorHint(error)?.message ?? errorText(error);
        });
      }
    } finally {
      if (mounted) setState(() => _translating = false);
    }
  }

  Future<void> _copy(String text) async {
    try {
      await api.copy(text);
      if (mounted) _notice('Kopyalandı');
    } catch (error) {
      if (mounted) _notice(errorText(error));
    }
  }

  Future<void> _clearHistory() async {
    setState(() => _clearing = true);
    try {
      await api.clearHistory();
      if (mounted) await _loadHistory();
    } catch (error) {
      if (mounted) _notice(errorText(error));
    } finally {
      if (mounted) setState(() => _clearing = false);
    }
  }

  Future<void> _changePack(LanguagePack pack, {required bool install}) async {
    setState(() => _packActions.add(pack.id));
    try {
      if (install) {
        await api.installPack(pack);
      } else {
        await api.removePack(pack.id);
      }
    } catch (error) {
      if (mounted) _notice(errorText(error));
    } finally {
      if (mounted) {
        await _loadPacks();
        if (mounted) setState(() => _packActions.remove(pack.id));
      }
    }
  }

  Future<void> _changePlugin(PluginInfo plugin, Json change) async {
    final revision = ++_pluginRevision;
    setState(() => _pluginActions.add(plugin.name));
    try {
      final result = await api.updatePlugin(plugin.name, change);
      if (mounted && revision == _pluginRevision) _acceptPlugins(result);
    } catch (error) {
      if (mounted) _notice(errorText(error));
    } finally {
      if (mounted) {
        setState(() => _pluginActions.remove(plugin.name));
        await _loadPlugins();
      }
    }
  }

  void _swapLanguages() {
    final result = _translation;
    final target = _target ?? _config?.targetLanguage;
    setState(() {
      if (result != null) {
        _text.text = result.translation;
        _source = result.to;
        _target = result.from;
        _translation = null;
      } else if (_source != 'auto' && target != null) {
        final from = _source;
        _source = target;
        _target = from;
      }
    });
    if (result != null) _translate();
  }

  Widget _translatePage() {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final target = _target ?? _config?.targetLanguage;
    final result = _translation;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        const PageHeader(title: 'Çevir', subtitle: 'Metni yazın ya da yapıştırın. Ctrl+Enter ile çevirin.'),
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 12,
          runSpacing: 8,
          children: [
            Wrap(
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 6,
              runSpacing: 6,
              children: [
                LanguageButton(value: _source, auto: true, onChanged: (v) => setState(() => _source = v)),
                IconButton(
                  tooltip: 'Dilleri değiştir',
                  onPressed: _translating || (_source == 'auto' && result == null) ? null : _swapLanguages,
                  icon: const Icon(Icons.swap_horiz),
                ),
                LanguageButton(value: target, onChanged: (v) => setState(() => _target = v)),
              ],
            ),
            FilledButton.icon(
              onPressed: _translating ? null : _translate,
              icon: _translating
                  ? SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2, color: scheme.onPrimary))
                  : const Icon(Icons.translate, size: 18),
              label: const Text('Çevir'),
            ),
          ],
        ),
        const SizedBox(height: 14),
        Expanded(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(
                child: Card(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _text,
                          expands: true,
                          minLines: null,
                          maxLines: null,
                          onChanged: (_) => setState(() {}),
                          textAlignVertical: TextAlignVertical.top,
                          style: const TextStyle(fontSize: 17, height: 1.45),
                          decoration: const InputDecoration(
                            hintText: 'Çevrilecek metin',
                            filled: false,
                            border: InputBorder.none,
                            enabledBorder: InputBorder.none,
                            focusedBorder: InputBorder.none,
                            contentPadding: EdgeInsets.fromLTRB(18, 16, 18, 8),
                          ),
                        ),
                      ),
                      _panelFooter([
                        Expanded(
                          child: Text('${_text.text.characters.length} karakter', maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
                        ),
                        IconButton(
                          tooltip: 'Temizle',
                          onPressed: _text.text.isEmpty
                              ? null
                              : () => setState(() {
                                  _text.clear();
                                  _translation = null;
                                }),
                          icon: const Icon(Icons.close, size: 18),
                        ),
                      ]),
                    ],
                  ),
                ),
              ),
              const SizedBox(width: 14),
              Expanded(
                child: Card(
                  color: scheme.surfaceContainer,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      Expanded(
                        child: result == null
                            ? Padding(
                                padding: const EdgeInsets.fromLTRB(18, 16, 18, 8),
                                child: Text(
                                  _translating ? 'Çevriliyor…' : 'Çeviri burada görünecek',
                                  style: TextStyle(fontSize: 17, color: scheme.onSurfaceVariant),
                                ),
                              )
                            : SingleChildScrollView(
                                padding: const EdgeInsets.fromLTRB(18, 16, 18, 8),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: [
                                    SelectableText(result.translation, style: const TextStyle(fontSize: 17, height: 1.45)),
                                    if (result.dictionary.isNotEmpty) DictionaryView(groups: result.dictionary),
                                  ],
                                ),
                              ),
                      ),
                      _panelFooter([
                        Expanded(
                          child: SingleChildScrollView(
                            scrollDirection: Axis.horizontal,
                            child: Row(
                              children: [
                                if (result != null) ...[
                                  EngineBadge(online: result.engine == 'online', reason: result.fallbackReason),
                                  const SizedBox(width: 8),
                                  Text(
                                    '${languageName(result.from)} → ${languageName(result.to)}',
                                    style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant),
                                  ),
                                ],
                              ],
                            ),
                          ),
                        ),
                        IconButton(
                          tooltip: 'Kopyala',
                          onPressed: result == null ? null : () => _copy(result.translation),
                          icon: const Icon(Icons.content_copy_outlined, size: 18),
                        ),
                      ]),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _translateTab() {
    final page = KeyedSubtree(key: _translateKey, child: _translatePage());
    if (!_showWelcome) return page;
    return ListView(
      children: [
        WelcomeCard(
          first: _firstLanguage,
          second: _secondLanguage,
          onFirst: (v) => _chooseLanguage(first: v),
          onSecond: (v) => _chooseLanguage(second: v),
          setup: _setup,
          plan: _plan,
          progress: _progress,
          catalogLoading: _loadingCatalog,
          catalogError: _catalogError,
          onRetryCatalog: () => _loadCatalog(refresh: true),
          onDownload: _downloadWelcomePacks,
          onDismiss: () => setState(() => _welcomeDismissed = true),
        ),
        const SizedBox(height: 18),
        SizedBox(height: 460, child: page),
      ],
    );
  }

  void _openTab(int tab) {
    setState(() => _tab = tab);
    _loadTab(tab);
  }

  Widget _panelFooter(List<Widget> children) => Padding(
    padding: const EdgeInsets.fromLTRB(14, 0, 6, 6),
    child: SizedBox(height: 40, child: Row(children: children)),
  );

  Widget _historyPage() => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      PageHeader(
        title: 'Geçmiş',
        subtitle: 'Son çeviriler. Tıklayınca çeviri panoya kopyalanır.',
        actions: [
          OutlinedButton.icon(
            onPressed: _clearing || _history.isEmpty ? null : _clearHistory,
            icon: const Icon(Icons.delete_outline, size: 18),
            label: const Text('Temizle'),
          ),
        ],
      ),
      Expanded(
        child: _history.isEmpty
            ? const EmptyState(icon: Icons.history, title: 'Henüz çeviri yok', message: 'Seçtiğiniz metinler çevrildikçe burada listelenir.')
            : ListView.separated(
                itemCount: _history.length,
                separatorBuilder: (_, _) => const SizedBox(height: 8),
                itemBuilder: (context, index) => _historyTile(_history[index]),
              ),
      ),
    ],
  );

  Widget _historyTile(HistoryItem item) {
    final scheme = Theme.of(context).colorScheme;
    return Card(
      clipBehavior: Clip.antiAlias,
      child: InkWell(
        onTap: () => _copy(item.translation),
        child: Padding(
          padding: const EdgeInsets.fromLTRB(16, 12, 10, 12),
          child: Row(
            children: [
              Expanded(
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(item.translation, maxLines: 2, overflow: TextOverflow.ellipsis, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w500)),
                    const SizedBox(height: 4),
                    Text(item.text, maxLines: 1, overflow: TextOverflow.ellipsis, style: TextStyle(fontSize: 13, color: scheme.onSurfaceVariant)),
                    const SizedBox(height: 8),
                    Row(
                      children: [
                        _tag('${item.from.toUpperCase()} → ${item.to.toUpperCase()}'),
                        if (item.engine == 'offline') ...[const SizedBox(width: 6), _tag('yerel model', color: AppTheme.offline)],
                        const SizedBox(width: 8),
                        Text(relativeTime(item.time), style: TextStyle(fontSize: 12, color: scheme.onSurfaceVariant)),
                      ],
                    ),
                  ],
                ),
              ),
              Icon(Icons.content_copy_outlined, size: 18, color: scheme.onSurfaceVariant),
            ],
          ),
        ),
      ),
    );
  }

  Widget _tag(String text, {Color? color}) {
    final scheme = Theme.of(context).colorScheme;
    final c = color ?? scheme.onSurfaceVariant;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 2),
      decoration: BoxDecoration(color: c.withValues(alpha: 0.12), borderRadius: BorderRadius.circular(6)),
      child: Text(text, style: TextStyle(fontSize: 11, fontWeight: FontWeight.w600, color: c)),
    );
  }

  String _packName(LanguagePack pack) => '${languageName(pack.from)} → ${languageName(pack.to)}';

  String _size(num? bytes) => bytes == null ? '' : '${(bytes / 1000000).toStringAsFixed(0)} MB';

  Widget _packsPage() {
    final scheme = Theme.of(context).colorScheme;
    final query = _search.text.trim().toLowerCase().replaceAll('i̇', 'i');
    final installed = _installed.map((pack) => pack.id).toSet();
    final catalog = [
      for (final pack in _catalog ?? <LanguagePack>[])
        if (!installed.contains(pack.id) &&
            '${pack.id} ${_packName(pack)}'.toLowerCase().replaceAll('i̇', 'i').contains(query))
          pack,
    ]..sort((a, b) => compareTr(_packName(a), _packName(b)));
    return ListView(
      children: [
        const PageHeader(
          title: 'Dil paketleri',
          subtitle: 'İnternet yokken kullanılan yerel modeller (Mozilla). Her yön ayrı pakettir.',
        ),
        const SectionLabel('Kurulu'),
        if (_installed.isEmpty && _progress.isEmpty)
          Card(
            child: Padding(
              padding: const EdgeInsets.all(16),
              child: Text('Kurulu paket yok. İnternetsiz çeviri için aşağıdan en az bir paket kurun.', style: TextStyle(color: scheme.onSurfaceVariant)),
            ),
          )
        else
          Card(
            child: Column(
              children: [
                for (final (i, pack) in _installed.indexed) ...[
                  if (i > 0) const Divider(indent: 16, endIndent: 16),
                  ListTile(
                    leading: _packIcon(true),
                    title: Text(_packName(pack), style: const TextStyle(fontWeight: FontWeight.w600)),
                    subtitle: Text('Sürüm ${pack.version}'),
                    trailing: TextButton(
                      onPressed: _packActions.contains(pack.id) ? null : () => _changePack(pack, install: false),
                      style: TextButton.styleFrom(foregroundColor: scheme.error),
                      child: const Text('Kaldır'),
                    ),
                  ),
                ],
                for (final progress in _progress.values)
                  ListTile(
                    leading: _packIcon(false),
                    title: Text('${progress.id} indiriliyor'),
                    subtitle: Padding(
                      padding: const EdgeInsets.only(top: 8),
                      child: LinearProgressIndicator(
                        borderRadius: BorderRadius.circular(2),
                        backgroundColor: scheme.surfaceContainerHighest,
                        value: progress.total != null && progress.total! > 0 ? (progress.received / progress.total!).clamp(0.0, 1.0) : null,
                      ),
                    ),
                  ),
              ],
            ),
          ),
        const SectionLabel('Katalog'),
        Row(
          children: [
            Expanded(
              child: TextField(
                controller: _search,
                onChanged: (_) => setState(() {}),
                decoration: const InputDecoration(hintText: 'Dil ara (ör. Almanca, de-en)', prefixIcon: Icon(Icons.search, size: 20)),
              ),
            ),
            const SizedBox(width: 8),
            IconButton(
              tooltip: 'Kataloğu yenile',
              onPressed: _loadingCatalog ? null : () => _loadCatalog(refresh: true),
              icon: const Icon(Icons.refresh),
            ),
          ],
        ),
        const SizedBox(height: 10),
        if (_loadingCatalog) const LinearProgressIndicator(),
        if (_catalogError case final error?)
          EmptyState(icon: Icons.cloud_off_outlined, title: 'Katalog alınamadı', message: '$error\nKatalog için internet bağlantısı gerekir.'),
        if (_catalog != null && catalog.isEmpty && _catalogError == null)
          const EmptyState(icon: Icons.search_off, title: 'Eşleşen paket yok'),
        if (catalog.isNotEmpty)
          Card(
            child: Column(
              children: [
                for (final (i, pack) in catalog.indexed) ...[
                  if (i > 0) const Divider(indent: 16, endIndent: 16),
                  ListTile(
                    dense: true,
                    title: Text(_packName(pack), style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w500)),
                    subtitle: Text([_size(pack.size), 'v${pack.version}', if (pack.experimental) 'deneysel'].join(' · ')),
                    trailing: FilledButton.tonal(
                      onPressed: _packActions.contains(pack.id) || _progress.containsKey(pack.id) ? null : () => _changePack(pack, install: true),
                      child: const Text('Kur'),
                    ),
                  ),
                ],
              ],
            ),
          ),
        const SizedBox(height: 16),
      ],
    );
  }

  Widget _packIcon(bool done) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      width: 36,
      height: 36,
      decoration: BoxDecoration(color: (done ? AppTheme.online : scheme.primary).withValues(alpha: 0.12), borderRadius: BorderRadius.circular(10)),
      child: Icon(done ? Icons.offline_pin_outlined : Icons.downloading, size: 20, color: done ? AppTheme.online : scheme.primary),
    );
  }

  static const _upcomingPlugins = {'dictionary'};

  static const _pluginMeta = {
    'dictionary': ('Sözlük modu', Icons.menu_book_outlined),
    'tray': ('Sistem tepsisi', Icons.widgets_outlined),
    'ocr': ('Ekrandan çeviri (OCR)', Icons.crop_free),
  };

  Widget _pluginsPage() {
    final scheme = Theme.of(context).colorScheme;
    return ListView(
      children: [
        const PageHeader(title: 'Eklentiler', subtitle: 'İsteğe bağlı özellikler. Kapalı eklentiler hiç yüklenmez ve kaynak kullanmaz.'),
        for (final plugin in _plugins) ...[
          Card(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(16, 14, 12, 14),
              child: Column(
                children: [
                  Row(
                    children: [
                      Container(
                        width: 40,
                        height: 40,
                        decoration: BoxDecoration(
                          color: plugin.enabled ? scheme.primary.withValues(alpha: 0.14) : scheme.surfaceContainer,
                          borderRadius: BorderRadius.circular(10),
                        ),
                        child: Icon(_pluginMeta[plugin.name]?.$2 ?? Icons.extension_outlined, size: 21, color: plugin.enabled ? scheme.primary : scheme.onSurfaceVariant),
                      ),
                      const SizedBox(width: 14),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Wrap(
                              spacing: 8,
                              runSpacing: 4,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: [
                                Text(_pluginMeta[plugin.name]?.$1 ?? plugin.name, style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600)),
                                if (_upcomingPlugins.contains(plugin.name)) _tag('Yakında', color: AppTheme.offline),
                              ],
                            ),
                            const SizedBox(height: 2),
                            Text(plugin.description, style: TextStyle(fontSize: 13, color: scheme.onSurfaceVariant)),
                          ],
                        ),
                      ),
                      Switch(
                        value: plugin.enabled,
                        // Kullanılamayan eklenti açılamaz; açık kaldıysa kapatılabilir.
                        onChanged: _pluginActions.contains(plugin.name) || (_upcomingPlugins.contains(plugin.name) && !plugin.enabled)
                            ? null
                            : (value) => _changePlugin(plugin, {'enabled': value}),
                      ),
                    ],
                  ),
                  if (plugin.name == 'ocr' && plugin.enabled)
                    Padding(
                      padding: const EdgeInsets.only(top: 12, right: 4),
                      child: OcrSettings(
                        languages: _ocr,
                        error: _ocrError,
                        unsupported: _ocrUnsupported,
                        selected: plugin.languages,
                        textController: _ocrLanguages,
                        busy: _pluginActions.contains(plugin.name),
                        shortcuts: _shortcuts,
                        onSave: (value) => _changePlugin(plugin, {'languages': value}),
                        onRefresh: () {
                          _loadPlugins();
                          _loadOcrLanguages();
                        },
                        onCopy: _copy,
                        onChangeShortcut: _showShortcuts,
                      ),
                    ),
                ],
              ),
            ),
          ),
          const SizedBox(height: 10),
        ],
      ],
    );
  }

  static const _destinations = [
    ('Çevir', Icons.translate),
    ('Geçmiş', Icons.history),
    ('Dil paketleri', Icons.download_for_offline_outlined),
    ('Eklentiler', Icons.extension_outlined),
    ('Ayarlar', Icons.tune),
  ];

  Widget _sidebar() {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final status = _status;
    return Container(
      width: 212,
      color: scheme.surfaceContainerLow,
      padding: const EdgeInsets.fromLTRB(12, 18, 12, 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(8, 0, 8, 22),
            child: Row(
              children: [
                Container(
                  width: 32,
                  height: 32,
                  decoration: BoxDecoration(
                    gradient: LinearGradient(colors: [scheme.primary, Color.lerp(scheme.primary, scheme.tertiary, 0.6)!]),
                    borderRadius: BorderRadius.circular(9),
                  ),
                  child: Icon(Icons.translate, size: 18, color: scheme.onPrimary),
                ),
                const SizedBox(width: 10),
                Text('Çeviri', style: theme.textTheme.titleMedium?.copyWith(fontWeight: FontWeight.w700)),
              ],
            ),
          ),
          for (final (i, (label, icon)) in _destinations.indexed) _navItem(i, label, icon),
          const Spacer(),
          Container(
            padding: const EdgeInsets.all(12),
            decoration: BoxDecoration(color: scheme.surfaceContainer, borderRadius: BorderRadius.circular(12)),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Container(
                      width: 7,
                      height: 7,
                      decoration: BoxDecoration(
                        color: _config == null ? scheme.error : AppTheme.online,
                        shape: BoxShape.circle,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Expanded(child: Text(_config == null ? 'Daemon bağlı değil' : 'Arka planda çalışıyor', style: const TextStyle(fontSize: 12, fontWeight: FontWeight.w600))),
                  ],
                ),
                const SizedBox(height: 6),
                Text(
                  [
                    if (_config case final c?) 'Motor: ${const {'auto': 'Otomatik', 'online': 'Yalnız çevrimiçi', 'offline': 'Yalnız çevrimdışı'}[c.engine] ?? c.engine}',
                    if (status != null) '${status.memoryMB} MB bellek',
                  ].join('\n'),
                  style: TextStyle(fontSize: 11.5, height: 1.4, color: scheme.onSurfaceVariant),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }

  Widget _navItem(int index, String label, IconData icon) {
    final scheme = Theme.of(context).colorScheme;
    final selected = _tab == index;
    return Padding(
      padding: const EdgeInsets.only(bottom: 2),
      child: Material(
        color: selected ? scheme.primary.withValues(alpha: 0.12) : Colors.transparent,
        borderRadius: BorderRadius.circular(10),
        child: InkWell(
          borderRadius: BorderRadius.circular(10),
          onTap: () => _openTab(index),
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
            child: Row(
              children: [
                Icon(icon, size: 20, color: selected ? scheme.primary : scheme.onSurfaceVariant),
                const SizedBox(width: 12),
                Expanded(
                  child: Text(
                    label,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: 14,
                      fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
                      color: selected ? scheme.primary : scheme.onSurface,
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) => CallbackShortcuts(
    bindings: {
      const SingleActivator(LogicalKeyboardKey.enter, control: true): () {
        if (_tab == 0) _translate();
      },
    },
    child: Focus(
      autofocus: true,
      child: Scaffold(
        body: Row(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _sidebar(),
            const VerticalDivider(width: 1),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.fromLTRB(28, 24, 28, 20),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (_errors[_tab] case final message?)
                      Container(
                        margin: const EdgeInsets.only(bottom: 14),
                        padding: const EdgeInsets.fromLTRB(14, 6, 6, 6),
                        decoration: BoxDecoration(
                          color: Theme.of(context).colorScheme.errorContainer.withValues(alpha: 0.6),
                          borderRadius: BorderRadius.circular(10),
                        ),
                        child: Row(
                          children: [
                            Icon(Icons.error_outline, size: 18, color: Theme.of(context).colorScheme.onErrorContainer),
                            const SizedBox(width: 10),
                            Expanded(child: Text(message, style: TextStyle(color: Theme.of(context).colorScheme.onErrorContainer))),
                            if (_tab == 0 && errorHint(_translateError) != null)
                              TextButton(
                                onPressed: () => _openTab(errorHint(_translateError)!.tab),
                                child: Text(errorHint(_translateError)!.action),
                              )
                            else
                              TextButton(onPressed: () => _loadTab(_tab == 0 ? 4 : _tab), child: const Text('Yeniden dene')),
                          ],
                        ),
                      ),
                    Expanded(
                      child: switch (_tab) {
                        0 => _translateTab(),
                        1 => _historyPage(),
                        2 => _packsPage(),
                        3 => _pluginsPage(),
                        _ => SettingsPage(
                          api: api,
                          config: _config,
                          status: _status,
                          shortcuts: _shortcuts,
                          shortcutsError: _shortcutsError,
                          onShortcutsChanged: (state) {
                            _shortcutRevision++;
                            _acceptShortcuts(state);
                          },
                          onReloadShortcuts: _loadShortcuts,
                          focusShortcuts: _focusShortcuts,
                          onShortcutsFocused: () => _focusShortcuts = false,
                          onSaved: () {
                            _loadConfig();
                            _loadStatus();
                          },
                        ),
                      },
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    ),
  );
}
