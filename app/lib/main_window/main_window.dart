import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';

import '../api/daemon_client.dart';
import '../languages.dart';
import 'settings.dart';

class MainWindow extends StatefulWidget {
  const MainWindow({super.key, required this.api});
  final DaemonClient api;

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
      _pluginRevision = 0;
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

  DaemonClient get api => widget.api;

  @override
  void initState() {
    super.initState();
    _loadConfig();
    _connect();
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
        if (_tab != 0) _loadTab(_tab);
      case 'translation' || 'history':
        _loadHistory();
      case 'config':
        _configRevision++;
        _acceptConfig(DaemonConfig.fromJson(event.data));
        if (_tab == 4) _loadStatus();
      case 'packs':
        _packRevision++;
        setState(() => _acceptPacks(readPacks(event.data)));
      case 'pack-progress':
        final progress = readProgress(event.data);
        setState(() => _progress[progress.id] = progress);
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
    _installed = packs.installed;
    _progress
      ..clear()
      ..addEntries(packs.installing.map((p) => MapEntry(p.id, p)));
    _errors.remove(2);
  }

  Future<void> _loadPacks() {
    final revision = ++_packRevision;
    return _load(2, api.packs, (value) {
      if (revision == _packRevision) setState(() => _acceptPacks(value));
    });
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

  void _loadTab(int tab) {
    switch (tab) {
      case 1:
        _loadHistory();
      case 2:
        _loadPacks();
        if (_catalog == null) _loadCatalog();
      case 3:
        _loadPlugins();
      case 4:
        _loadConfig();
        _loadStatus();
    }
  }

  Future<void> _translate() async {
    if (_translating || _text.text.trim().isEmpty) return;
    setState(() {
      _translating = true;
      _errors.remove(0);
    });
    try {
      final result = await api.translate(
        _text.text,
        from: _source,
        to: _target,
      );
      if (mounted) setState(() => _translation = result);
    } catch (error) {
      if (mounted) setState(() => _errors[0] = errorText(error));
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

  Widget _translatePage() {
    final target = _target ?? _config?.targetLanguage;
    final result = _translation;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Wrap(
          spacing: 16,
          crossAxisAlignment: WrapCrossAlignment.center,
          children: [
            DropdownButton<String>(
              value: _source,
              items: languageItems(_source, auto: true),
              onChanged: (value) => setState(() => _source = value!),
            ),
            const Icon(Icons.arrow_forward),
            DropdownButton<String>(
              value: target,
              hint: const Text('Varsayılan hedef dil'),
              items: languageItems(target),
              onChanged: (value) => setState(() => _target = value),
            ),
            FilledButton(
              onPressed: _translating ? null : _translate,
              child: const Text('Çevir'),
            ),
          ],
        ),
        const SizedBox(height: 10),
        if (_translating) const LinearProgressIndicator(),
        Expanded(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(
                child: TextField(
                  controller: _text,
                  expands: true,
                  minLines: null,
                  maxLines: null,
                  textAlignVertical: TextAlignVertical.top,
                  decoration: const InputDecoration(
                    labelText: 'Kaynak metin',
                    alignLabelWithHint: true,
                    border: OutlineInputBorder(),
                  ),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                child: Card(
                  margin: EdgeInsets.zero,
                  child: Padding(
                    padding: const EdgeInsets.all(12),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Expanded(
                              child: Text(
                                result == null
                                    ? 'Çeviri'
                                    : '${result.from.toUpperCase()} → ${result.to.toUpperCase()}',
                              ),
                            ),
                            IconButton(
                              tooltip: 'Kopyala',
                              onPressed: result == null
                                  ? null
                                  : () => _copy(result.translation),
                              icon: const Icon(Icons.copy),
                            ),
                          ],
                        ),
                        Expanded(
                          child: SingleChildScrollView(
                            child: SelectableText(
                              result?.translation ?? '',
                              style: Theme.of(context).textTheme.titleLarge,
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _historyPage() => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      TextButton.icon(
        onPressed: _clearing || _history.isEmpty ? null : _clearHistory,
        icon: const Icon(Icons.delete_outline),
        label: const Text('Geçmişi temizle'),
      ),
      Expanded(
        child: _history.isEmpty
            ? const Center(child: Text('Çeviri geçmişi boş.'))
            : ListView.builder(
                itemCount: _history.length,
                itemBuilder: (context, index) {
                  final item = _history[index];
                  return ListTile(
                    title: Text(
                      item.translation,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    subtitle: Text(
                      '${item.from.toUpperCase()} → ${item.to.toUpperCase()} · ${item.text}',
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                    ),
                    trailing: const Icon(Icons.copy),
                    onTap: () => _copy(item.translation),
                  );
                },
              ),
      ),
    ],
  );

  String _packName(LanguagePack pack) =>
      '${languages[pack.from] ?? pack.from} → ${languages[pack.to] ?? pack.to}';

  Widget _packsPage() {
    final query = _search.text.trim().toLowerCase().replaceAll('i̇', 'i');
    final installed = _installed.map((pack) => pack.id).toSet();
    return ListView(
      children: [
        Text('Kurulu paketler', style: Theme.of(context).textTheme.titleLarge),
        if (_installed.isEmpty)
          const ListTile(title: Text('Kurulu dil paketi yok.')),
        for (final pack in _installed)
          ListTile(
            title: Text(_packName(pack)),
            subtitle: Text('Sürüm ${pack.version}'),
            trailing: TextButton(
              onPressed: _packActions.contains(pack.id)
                  ? null
                  : () => _changePack(pack, install: false),
              child: const Text('Kaldır'),
            ),
          ),
        for (final progress in _progress.values)
          ListTile(
            title: Text('${progress.id} indiriliyor'),
            subtitle: LinearProgressIndicator(
              value: progress.total != null && progress.total! > 0
                  ? (progress.received / progress.total!).clamp(0.0, 1.0)
                  : null,
            ),
          ),
        const Divider(),
        Row(
          children: [
            Expanded(
              child: Text(
                'Katalog',
                style: Theme.of(context).textTheme.titleLarge,
              ),
            ),
            IconButton(
              tooltip: 'Kataloğu yenile',
              onPressed: _loadingCatalog
                  ? null
                  : () => _loadCatalog(refresh: true),
              icon: const Icon(Icons.refresh),
            ),
          ],
        ),
        TextField(
          controller: _search,
          onChanged: (_) => setState(() {}),
          decoration: const InputDecoration(
            labelText: 'Dil paketi ara',
            prefixIcon: Icon(Icons.search),
          ),
        ),
        if (_loadingCatalog) const LinearProgressIndicator(),
        if (_catalogError case final error?)
          ListTile(
            title: Text(error),
            subtitle: const Text(
              'Kataloğu açmak için internet bağlantısı gerekir.',
            ),
          ),
        for (final pack in _catalog ?? <LanguagePack>[])
          if ('${pack.id} ${_packName(pack)}'
              .toLowerCase()
              .replaceAll('i̇', 'i')
              .contains(query))
            ListTile(
              title: Text(_packName(pack)),
              subtitle: Text(
                [
                  if (pack.size case final size?)
                    '${(size / 1000000).toStringAsFixed(1)} MB',
                  if (pack.experimental) 'deneysel',
                ].join(' · '),
              ),
              trailing: installed.contains(pack.id)
                  ? const Text('Kurulu')
                  : TextButton(
                      onPressed:
                          _packActions.contains(pack.id) ||
                              _progress.containsKey(pack.id)
                          ? null
                          : () => _changePack(pack, install: true),
                      child: const Text('Kur'),
                    ),
            ),
      ],
    );
  }

  Widget _pluginsPage() => ListView(
    children: [
      const Padding(
        padding: EdgeInsets.only(bottom: 12),
        child: Text('Kapalı eklentiler hiç yüklenmez, kaynak kullanmaz.'),
      ),
      for (final plugin in _plugins) ...[
        SwitchListTile(
          title: Text(
            const {
                  'dictionary': 'Sözlük',
                  'tray': 'Sistem tepsisi',
                  'ocr': 'Ekrandan çeviri',
                }[plugin.name] ??
                plugin.name,
          ),
          subtitle: Text(plugin.description),
          value: plugin.enabled,
          onChanged: _pluginActions.contains(plugin.name)
              ? null
              : (value) => _changePlugin(plugin, {'enabled': value}),
        ),
        if (plugin.name == 'ocr')
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: Row(
              children: [
                Expanded(
                  child: TextField(
                    controller: _ocrLanguages,
                    decoration: const InputDecoration(
                      labelText: 'OCR dilleri',
                      hintText: 'eng+tur',
                    ),
                  ),
                ),
                const SizedBox(width: 8),
                TextButton(
                  onPressed: _pluginActions.contains(plugin.name)
                      ? null
                      : () => _changePlugin(plugin, {
                          'languages': _ocrLanguages.text.trim(),
                        }),
                  child: const Text('Kaydet'),
                ),
              ],
            ),
          ),
      ],
    ],
  );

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
            NavigationRail(
              selectedIndex: _tab,
              labelType: NavigationRailLabelType.all,
              onDestinationSelected: (tab) {
                setState(() => _tab = tab);
                _loadTab(tab);
              },
              destinations: const [
                NavigationRailDestination(
                  icon: Icon(Icons.translate),
                  label: Text('Çevir'),
                ),
                NavigationRailDestination(
                  icon: Icon(Icons.history),
                  label: Text('Geçmiş'),
                ),
                NavigationRailDestination(
                  icon: Icon(Icons.download),
                  label: Text('Dil paketleri'),
                ),
                NavigationRailDestination(
                  icon: Icon(Icons.extension_outlined),
                  label: Text('Eklentiler'),
                ),
                NavigationRailDestination(
                  icon: Icon(Icons.settings_outlined),
                  label: Text('Ayarlar'),
                ),
              ],
            ),
            const VerticalDivider(width: 1),
            Expanded(
              child: Padding(
                padding: const EdgeInsets.all(16),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (_errors[_tab] case final message?)
                      Row(
                        children: [
                          Expanded(
                            child: Text(
                              message,
                              style: TextStyle(
                                color: Theme.of(context).colorScheme.error,
                              ),
                            ),
                          ),
                          if (_tab != 0)
                            TextButton(
                              onPressed: () => _loadTab(_tab),
                              child: const Text('Yeniden dene'),
                            ),
                        ],
                      ),
                    Expanded(
                      child: switch (_tab) {
                        0 => _translatePage(),
                        1 => _historyPage(),
                        2 => _packsPage(),
                        3 => _pluginsPage(),
                        _ => SettingsPage(
                          api: api,
                          config: _config,
                          status: _status,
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
