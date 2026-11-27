import dbus from 'dbus-next';

const { Variant, DBusError } = dbus;
const { Interface, ACCESS_READ } = dbus.interface;

export const MENU_PATH = '/MenuBar';

// Sabit menü öğesi kimlikleri
export const MENU_IDS = {
  ROOT: 0,
  TRANSLATE_SELECTION: 1,
  OPEN_WINDOW: 2,
  SEP_1: 3,
  ENGINE_SUBMENU: 4,
  SEP_2: 5,
  HIDE_TRAY: 6,
  ENGINE_AUTO: 10,
  ENGINE_ONLINE: 11,
  ENGINE_OFFLINE: 12,
};

const ENGINE_ITEMS = [
  { id: MENU_IDS.ENGINE_AUTO, value: 'auto', label: 'Otomatik' },
  { id: MENU_IDS.ENGINE_ONLINE, value: 'online', label: 'Yalnız çevrimiçi' },
  { id: MENU_IDS.ENGINE_OFFLINE, value: 'offline', label: 'Yalnız çevrimdışı' },
];

function filterProperties(props, propertyNames) {
  if (!Array.isArray(propertyNames) || propertyNames.length === 0) {
    return props;
  }
  const filtered = {};
  for (const name of propertyNames) {
    if (Object.prototype.hasOwnProperty.call(props, name)) {
      filtered[name] = props[name];
    }
  }
  return filtered;
}

/**
 * com.canonical.dbusmenu arayüzü.
 * KDE Plasma sistem tepsisi sağ tık menüsünü sağlar.
 */
export class TrayMenu extends Interface {
  constructor({ engine = 'auto', onTranslateSelection, onOpenWindow, onSelectEngine, onHideTray }) {
    super('com.canonical.dbusmenu');
    this._engine = engine;
    this._revision = 1;
    this._handlers = {
      onTranslateSelection,
      onOpenWindow,
      onSelectEngine,
      onHideTray,
    };
  }

  get Version() {
    return 3;
  }

  get TextDirection() {
    return 'ltr';
  }

  get Status() {
    return 'normal';
  }

  get IconThemePath() {
    return [];
  }

  _buildTree() {
    const engineChildren = ENGINE_ITEMS.map((item) => ({
      id: item.id,
      properties: {
        label: new Variant('s', item.label),
        'toggle-type': new Variant('s', 'radio'),
        'toggle-state': new Variant('i', this._engine === item.value ? 1 : 0),
        enabled: new Variant('b', true),
        visible: new Variant('b', true),
      },
      children: [],
    }));

    return {
      id: MENU_IDS.ROOT,
      properties: {
        'children-display': new Variant('s', 'submenu'),
      },
      children: [
        {
          id: MENU_IDS.TRANSLATE_SELECTION,
          properties: {
            label: new Variant('s', 'Seçimi çevir'),
            enabled: new Variant('b', true),
            visible: new Variant('b', true),
          },
          children: [],
        },
        {
          id: MENU_IDS.OPEN_WINDOW,
          properties: {
            label: new Variant('s', 'Pencereyi aç'),
            enabled: new Variant('b', true),
            visible: new Variant('b', true),
          },
          children: [],
        },
        {
          id: MENU_IDS.SEP_1,
          properties: {
            type: new Variant('s', 'separator'),
            visible: new Variant('b', true),
          },
          children: [],
        },
        {
          id: MENU_IDS.ENGINE_SUBMENU,
          properties: {
            label: new Variant('s', 'Motor'),
            'children-display': new Variant('s', 'submenu'),
            enabled: new Variant('b', true),
            visible: new Variant('b', true),
          },
          children: engineChildren,
        },
        {
          id: MENU_IDS.SEP_2,
          properties: {
            type: new Variant('s', 'separator'),
            visible: new Variant('b', true),
          },
          children: [],
        },
        {
          id: MENU_IDS.HIDE_TRAY,
          properties: {
            label: new Variant('s', 'Tepsi simgesini gizle'),
            enabled: new Variant('b', true),
            visible: new Variant('b', true),
          },
          children: [],
        },
      ],
    };
  }

  _findNode(node, id) {
    if (node.id === id) return node;
    for (const child of node.children) {
      const found = this._findNode(child, id);
      if (found) return found;
    }
    return null;
  }

  _collectNodes(node, map) {
    map.set(node.id, node);
    for (const child of node.children) {
      this._collectNodes(child, map);
    }
  }

  _serializeNode(node, recursionDepth, propertyNames) {
    const props = filterProperties(node.properties, propertyNames);
    let children = [];
    if (recursionDepth !== 0 && node.children.length > 0) {
      const nextDepth = recursionDepth < 0 ? -1 : recursionDepth - 1;
      children = node.children.map(
        (child) => new Variant('(ia{sv}av)', this._serializeNode(child, nextDepth, propertyNames))
      );
    }
    return [node.id, props, children];
  }

  /** Motor değiştiğinde radyo öğelerini günceller ve D-Bus sinyallerini yayınlar. */
  setEngine(engine) {
    if (!['auto', 'online', 'offline'].includes(engine) || engine === this._engine) {
      return false;
    }
    this._engine = engine;
    this._revision += 1;

    const updated = ENGINE_ITEMS.map((item) => [
      item.id,
      { 'toggle-state': new Variant('i', this._engine === item.value ? 1 : 0) },
    ]);
    this.ItemsPropertiesUpdated(updated, []);
    this.LayoutUpdated(this._revision, MENU_IDS.ROOT);
    return true;
  }

  GetLayout(parentId, recursionDepth, propertyNames) {
    const root = this._buildTree();
    const target = this._findNode(root, parentId);
    if (!target) {
      throw new DBusError('com.canonical.dbusmenu.Error', `Bilinmeyen menü öğesi: ${parentId}`);
    }
    return [this._revision, this._serializeNode(target, recursionDepth, propertyNames)];
  }

  GetGroupProperties(ids, propertyNames) {
    const map = new Map();
    this._collectNodes(this._buildTree(), map);
    const targetIds = Array.isArray(ids) && ids.length > 0 ? ids : [...map.keys()];
    const result = [];
    for (const id of targetIds) {
      const node = map.get(id);
      if (node) {
        result.push([id, filterProperties(node.properties, propertyNames)]);
      }
    }
    return result;
  }

  GetProperty(id, name) {
    const node = this._findNode(this._buildTree(), id);
    if (!node || !Object.prototype.hasOwnProperty.call(node.properties, name)) {
      throw new DBusError('com.canonical.dbusmenu.Error', `Özellik bulunamadı: ${id}.${name}`);
    }
    return node.properties[name];
  }

  Event(id, eventId, _data, _timestamp) {
    if (eventId !== 'clicked') return;
    const run = (fn) => {
      if (!fn) return;
      Promise.resolve(fn()).catch((err) => {
        console.error('[tepsi] Menü eylemi başarısız:', err?.message || err);
      });
    };

    switch (id) {
      case MENU_IDS.TRANSLATE_SELECTION:
        run(this._handlers.onTranslateSelection);
        break;
      case MENU_IDS.OPEN_WINDOW:
        run(this._handlers.onOpenWindow);
        break;
      case MENU_IDS.ENGINE_AUTO:
        run(() => this._handlers.onSelectEngine?.('auto'));
        break;
      case MENU_IDS.ENGINE_ONLINE:
        run(() => this._handlers.onSelectEngine?.('online'));
        break;
      case MENU_IDS.ENGINE_OFFLINE:
        run(() => this._handlers.onSelectEngine?.('offline'));
        break;
      case MENU_IDS.HIDE_TRAY:
        run(this._handlers.onHideTray);
        break;
      default:
        break;
    }
  }

  EventGroup(events) {
    for (const [id, eventId, data, timestamp] of events) {
      this.Event(id, eventId, data, timestamp);
    }
    return [];
  }

  AboutToShow(_id) {
    return false;
  }

  AboutToShowGroup(_ids) {
    return [[], []];
  }

  // Sinyaller (dbus-next configureMembers tarafından sarılır)
  ItemsPropertiesUpdated(updatedProps, removedProps) {
    return [updatedProps, removedProps];
  }

  LayoutUpdated(revision, parent) {
    return [revision, parent];
  }

  ItemActivationRequested(id, timestamp) {
    return [id, timestamp];
  }
}

TrayMenu.configureMembers({
  properties: {
    Version: { signature: 'u', access: ACCESS_READ },
    TextDirection: { signature: 's', access: ACCESS_READ },
    Status: { signature: 's', access: ACCESS_READ },
    IconThemePath: { signature: 'as', access: ACCESS_READ },
  },
  methods: {
    GetLayout: { inSignature: 'iias', outSignature: 'u(ia{sv}av)' },
    GetGroupProperties: { inSignature: 'aias', outSignature: 'a(ia{sv})' },
    GetProperty: { inSignature: 'is', outSignature: 'v' },
    Event: { inSignature: 'isvu', outSignature: '' },
    EventGroup: { inSignature: 'a(isvu)', outSignature: 'ai' },
    AboutToShow: { inSignature: 'i', outSignature: 'b' },
    AboutToShowGroup: { inSignature: 'ai', outSignature: 'aiai' },
  },
  signals: {
    ItemsPropertiesUpdated: { signature: 'a(ia{sv})a(ias)' },
    LayoutUpdated: { signature: 'ui' },
    ItemActivationRequested: { signature: 'iu' },
  },
});
