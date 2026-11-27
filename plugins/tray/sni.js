import dbus from 'dbus-next';
import { MENU_PATH } from './dbusmenu.js';

const { Interface, ACCESS_READ } = dbus.interface;

export const SNI_PATH = '/StatusNotifierItem';

const ENGINE_LABELS = {
  auto: 'Otomatik',
  online: 'Çevrimiçi',
  offline: 'Çevrimdışı',
};

/**
 * org.kde.StatusNotifierItem arayüzü.
 * KDE Plasma sistem tepsisinde simge, ipucu (tooltip) ve sol tık eylemini sunar.
 */
export class StatusNotifierItem extends Interface {
  constructor({ engine = 'auto', onActivate } = {}) {
    super('org.kde.StatusNotifierItem');
    this._engine = engine;
    this._onActivate = onActivate;
  }

  get Category() {
    return 'ApplicationStatus';
  }

  get Id() {
    return 'translate';
  }

  get Title() {
    return 'Çeviri';
  }

  get Status() {
    return 'Active';
  }

  get WindowId() {
    return 0;
  }

  get IconName() {
    return 'accessories-dictionary';
  }

  get IconPixmap() {
    return [];
  }

  get IconThemePath() {
    return '';
  }

  get OverlayIconName() {
    return '';
  }

  get OverlayIconPixmap() {
    return [];
  }

  get AttentionIconName() {
    return '';
  }

  get AttentionIconPixmap() {
    return [];
  }

  get AttentionMovieName() {
    return '';
  }

  get ToolTip() {
    const label = ENGINE_LABELS[this._engine] || ENGINE_LABELS.auto;
    return [this.IconName, [], this.Title, `Motor: ${label}`];
  }

  get ItemIsMenu() {
    return false;
  }

  get Menu() {
    return MENU_PATH;
  }

  /** Aktif motor değiştiğinde ipucunu günceller ve NewToolTip sinyali yayınlar. */
  setEngine(engine) {
    if (!Object.prototype.hasOwnProperty.call(ENGINE_LABELS, engine) || engine === this._engine) {
      return false;
    }
    this._engine = engine;
    this.NewToolTip();
    return true;
  }

  Activate(_x, _y) {
    if (this._onActivate) {
      Promise.resolve(this._onActivate()).catch((err) => {
        console.error('[tepsi] Seçim çevirisi başlatılamadı:', err?.message || err);
      });
    }
  }

  ContextMenu(_x, _y) {}

  SecondaryActivate(_x, _y) {}

  Scroll(_delta, _orientation) {}

  ProvideXdgActivationToken(_token) {}

  // Sinyaller (dbus-next configureMembers tarafından sarılır)
  NewTitle() {}

  NewIcon() {}

  NewAttentionIcon() {}

  NewOverlayIcon() {}

  NewMenu() {}

  NewToolTip() {}

  NewStatus(status) {
    return status;
  }
}

StatusNotifierItem.configureMembers({
  properties: {
    Category: { signature: 's', access: ACCESS_READ },
    Id: { signature: 's', access: ACCESS_READ },
    Title: { signature: 's', access: ACCESS_READ },
    Status: { signature: 's', access: ACCESS_READ },
    WindowId: { signature: 'i', access: ACCESS_READ },
    IconName: { signature: 's', access: ACCESS_READ },
    IconPixmap: { signature: 'a(iiay)', access: ACCESS_READ },
    IconThemePath: { signature: 's', access: ACCESS_READ },
    OverlayIconName: { signature: 's', access: ACCESS_READ },
    OverlayIconPixmap: { signature: 'a(iiay)', access: ACCESS_READ },
    AttentionIconName: { signature: 's', access: ACCESS_READ },
    AttentionIconPixmap: { signature: 'a(iiay)', access: ACCESS_READ },
    AttentionMovieName: { signature: 's', access: ACCESS_READ },
    ToolTip: { signature: '(sa(iiay)ss)', access: ACCESS_READ },
    ItemIsMenu: { signature: 'b', access: ACCESS_READ },
    Menu: { signature: 'o', access: ACCESS_READ },
  },
  methods: {
    Activate: { inSignature: 'ii', outSignature: '' },
    ContextMenu: { inSignature: 'ii', outSignature: '' },
    SecondaryActivate: { inSignature: 'ii', outSignature: '' },
    Scroll: { inSignature: 'is', outSignature: '' },
    ProvideXdgActivationToken: { inSignature: 's', outSignature: '' },
  },
  signals: {
    NewTitle: { signature: '' },
    NewIcon: { signature: '' },
    NewAttentionIcon: { signature: '' },
    NewOverlayIcon: { signature: '' },
    NewMenu: { signature: '' },
    NewToolTip: { signature: '' },
    NewStatus: { signature: 's' },
  },
});
