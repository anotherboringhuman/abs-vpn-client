/* @ds-bundle: {"format":4,"namespace":"ABS","components":[{"name":"Button"},{"name":"ConnectButton"},{"name":"ConnectionStatus"},{"name":"ListGroup"},{"name":"ServerRow"},{"name":"SettingRow"},{"name":"Switch"},{"name":"Segmented"},{"name":"TextField"},{"name":"PlanCard"},{"name":"Badge"},{"name":"Notice"},{"name":"Icon"}]} */
(function () {
  var React = window.React;
  var h = React.createElement;

  function cx() {
    var out = [];
    for (var i = 0; i < arguments.length; i++) if (arguments[i]) out.push(arguments[i]);
    return out.join(' ');
  }
  function omit(obj, keys) {
    var out = {};
    for (var k in obj) if (Object.prototype.hasOwnProperty.call(obj, k) && keys.indexOf(k) < 0) out[k] = obj[k];
    return out;
  }

  /* ---------- Icon: 24px grid, 1.75 stroke, round caps ---------- */
  var ICONS = {
    power: [['path', { d: 'M12 3v8' }], ['path', { d: 'M6.3 6.8a8 8 0 1 0 11.4 0' }]],
    shield: [['path', { d: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z' }]],
    'shield-check': [['path', { d: 'M12 3l7 3v5c0 4.5-3 8.3-7 10-4-1.7-7-5.5-7-10V6l7-3z' }], ['path', { d: 'M9 12l2 2 4-4' }]],
    globe: [['circle', { cx: 12, cy: 12, r: 9 }], ['path', { d: 'M3 12h18' }], ['path', { d: 'M12 3c2.5 2.6 3.8 5.6 3.8 9s-1.3 6.4-3.8 9c-2.5-2.6-3.8-5.6-3.8-9S9.5 5.6 12 3z' }]],
    check: [['path', { d: 'M5 12.5l4.5 4.5L19 7.5' }]],
    'chevron-right': [['path', { d: 'M9 5l7 7-7 7' }]],
    'chevron-left': [['path', { d: 'M15 5l-7 7 7 7' }]],
    settings: [['path', { d: 'M4 7h10M18 7h2M4 17h4M12 17h8' }], ['circle', { cx: 16, cy: 7, r: 2 }], ['circle', { cx: 10, cy: 17, r: 2 }]],
    lock: [['rect', { x: 5, y: 11, width: 14, height: 10, rx: 2 }], ['path', { d: 'M8 11V8a4 4 0 0 1 8 0v3' }]],
    bolt: [['path', { d: 'M13 3L5 13.5h6L10 21l8-10.5h-6L13 3z' }]],
    copy: [['rect', { x: 8, y: 8, width: 12, height: 12, rx: 2 }], ['path', { d: 'M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2' }]],
    info: [['circle', { cx: 12, cy: 12, r: 9 }], ['path', { d: 'M12 11v5M12 7.5v.5' }]],
    alert: [['path', { d: 'M12 3.5L2.8 19.5h18.4L12 3.5z' }], ['path', { d: 'M12 10v4M12 17v.5' }]],
    user: [['circle', { cx: 12, cy: 8, r: 4 }], ['path', { d: 'M4 21c0-4 3.6-6.5 8-6.5s8 2.5 8 6.5' }]],
    search: [['circle', { cx: 11, cy: 11, r: 7 }], ['path', { d: 'M20 20l-4-4' }]],
    close: [['path', { d: 'M6 6l12 12M18 6L6 18' }]],
    star: [['path', { d: 'M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8-5.2-2.7-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z' }]]
  };

  function Icon(props) {
    var name = props.name, size = props.size || 24, sw = props.strokeWidth || 1.75;
    var parts = ICONS[name] || [];
    return h('svg', {
      className: cx('abs-icon', props.className),
      width: size, height: size, viewBox: '0 0 24 24', fill: 'none', stroke: 'currentColor',
      strokeWidth: sw, strokeLinecap: 'round', strokeLinejoin: 'round',
      'aria-hidden': props.title ? undefined : true, role: props.title ? 'img' : undefined
    }, props.title ? h('title', null, props.title) : null, parts.map(function (p, i) { return h(p[0], Object.assign({ key: i }, p[1])); }));
  }
  Icon.names = Object.keys(ICONS);

  /* ---------- Button ---------- */
  function Button(props) {
    var variant = props.variant || 'primary', size = props.size || 'md';
    var rest = omit(props, ['variant', 'size', 'block', 'loading', 'icon', 'iconRight', 'children', 'className']);
    return h('button', Object.assign({ type: 'button' }, rest, {
      className: cx('abs-btn', 'abs-btn--' + variant, 'abs-btn--' + size, props.block && 'abs-btn--block', props.loading && 'is-loading', props.className),
      disabled: props.disabled || props.loading,
      'aria-busy': props.loading ? true : undefined
    }),
      props.loading ? h('span', { className: 'abs-spinner', 'aria-hidden': true }) : (props.icon ? h(Icon, { name: props.icon, size: 20 }) : null),
      props.children != null ? h('span', null, props.children) : null,
      props.iconRight && !props.loading ? h(Icon, { name: props.iconRight, size: 20 }) : null
    );
  }

  /* ---------- ConnectButton ---------- */
  var CONNECT_LABEL = { off: 'Подключить VPN', connecting: 'Отменить подключение', on: 'Отключить VPN' };
  function ConnectButton(props) {
    var state = props.state || 'off';
    var size = props.size || 168;
    return h('button', {
      type: 'button',
      className: cx('abs-connect', 'abs-connect--' + state, props.className),
      style: { width: size, height: size },
      onClick: props.onClick,
      disabled: props.disabled,
      'aria-label': props['aria-label'] || CONNECT_LABEL[state],
      'aria-pressed': state === 'on'
    },
      state === 'connecting' ? h('span', { className: 'abs-connect__ring', 'aria-hidden': true }) : null,
      h(Icon, { name: 'power', size: Math.round(size * 0.29), strokeWidth: 2 })
    );
  }

  /* ---------- ConnectionStatus ---------- */
  var STATUS_TEXT = { off: 'Не защищено', connecting: 'Подключение…', on: 'Защищено' };
  function ConnectionStatus(props) {
    var state = props.state || 'off';
    var meta = [];
    if (props.server) meta.push(h('span', { key: 's' }, props.server));
    if (props.ip) meta.push(h('span', { key: 'i', className: 'mono' }, props.ip));
    if (props.time && state === 'on') meta.push(h('span', { key: 't', className: 'mono' }, props.time));
    return h('div', { className: cx('abs-status', 'abs-status--' + state, props.className), role: 'status', 'aria-live': 'polite' },
      h('div', { className: 'abs-status__row' },
        h('span', { className: 'abs-status__dot', 'aria-hidden': true }),
        h('span', { className: 'label abs-status__kicker' }, state === 'on' ? 'VPN включён' : state === 'connecting' ? 'Соединяемся' : 'VPN выключен')
      ),
      h('div', { className: 'display abs-status__title' }, props.title || STATUS_TEXT[state]),
      meta.length ? h('div', { className: 'caption abs-status__meta' }, meta.reduce(function (acc, m, i) {
        if (i) acc.push(h('span', { key: 'd' + i, 'aria-hidden': true, className: 'abs-status__sep' }, '·'));
        acc.push(m); return acc;
      }, [])) : null
    );
  }

  /* ---------- ListGroup ---------- */
  function ListGroup(props) {
    return h('section', { className: cx('abs-group', props.className) },
      props.title ? h('div', { className: 'label abs-group__title' }, props.title) : null,
      h('div', { className: 'abs-group__body', role: props.role }, props.children),
      props.footer ? h('div', { className: 'caption abs-group__footer' }, props.footer) : null
    );
  }

  /* ---------- ServerRow ---------- */
  function signalLevel(ping) {
    if (ping == null) return 0;
    if (ping < 60) return 3;
    if (ping < 150) return 2;
    return 1;
  }
  function Signal(props) {
    var lvl = props.level;
    return h('span', { className: 'abs-signal', 'aria-hidden': true },
      [0, 1, 2].map(function (i) { return h('span', { key: i, className: cx('abs-signal__bar', i < lvl && 'is-on'), style: { height: 6 + i * 4 } }); })
    );
  }
  function ServerRow(props) {
    var lvl = signalLevel(props.ping);
    var label = [props.country, props.city, props.ping != null ? props.ping + ' мс' : null].filter(Boolean).join(', ');
    return h('button', {
      type: 'button',
      className: cx('abs-row', 'abs-server', props.selected && 'is-selected', props.className),
      onClick: props.onClick, disabled: props.disabled,
      role: 'radio', 'aria-checked': !!props.selected, 'aria-label': label
    },
      h('span', { className: 'mono-small abs-server__code' }, props.code),
      h('span', { className: 'abs-row__text' },
        h('span', { className: 'headline abs-row__title' }, props.country),
        props.city ? h('span', { className: 'caption abs-row__sub' }, props.city) : null
      ),
      props.ping != null ? h('span', { className: 'abs-server__ping' }, h(Signal, { level: lvl }), h('span', { className: 'mono-small' }, props.ping + ' мс')) : null,
      h('span', { className: 'abs-server__check' }, props.selected ? h(Icon, { name: 'check', size: 20, strokeWidth: 2.25 }) : null)
    );
  }

  /* ---------- Switch ---------- */
  function Switch(props) {
    var rest = omit(props, ['checked', 'onChange', 'label', 'className']);
    return h('button', Object.assign({}, rest, {
      type: 'button', role: 'switch', 'aria-checked': !!props.checked,
      'aria-label': props.label,
      className: cx('abs-switch', props.checked && 'is-on', props.className),
      onClick: function () { if (props.onChange) props.onChange(!props.checked); }
    }), h('span', { className: 'abs-switch__thumb' }));
  }

  /* ---------- SettingRow ---------- */
  function SettingRow(props) {
    var interactive = !!props.onClick && !props.control;
    var Tag = interactive ? 'button' : 'div';
    return h(Tag, {
      type: interactive ? 'button' : undefined,
      className: cx('abs-row', 'abs-setting', interactive && 'is-link', props.className),
      onClick: interactive ? props.onClick : undefined
    },
      props.icon ? h('span', { className: 'abs-setting__icon' }, h(Icon, { name: props.icon, size: 22 })) : null,
      h('span', { className: 'abs-row__text' },
        h('span', { className: 'headline abs-row__title' }, props.title),
        props.description ? h('span', { className: 'caption abs-row__sub' }, props.description) : null
      ),
      props.value ? h('span', { className: 'body abs-setting__value' }, props.value) : null,
      props.control || null,
      interactive ? h(Icon, { name: 'chevron-right', size: 20, className: 'abs-setting__chev' }) : null
    );
  }

  /* ---------- Segmented ---------- */
  function Segmented(props) {
    var opts = props.options || [];
    return h('div', { className: cx('abs-seg', props.className), role: 'radiogroup', 'aria-label': props.label },
      opts.map(function (o) {
        var v = typeof o === 'string' ? o : o.value, l = typeof o === 'string' ? o : o.label;
        var on = v === props.value;
        return h('button', {
          key: v, type: 'button', role: 'radio', 'aria-checked': on,
          className: cx('abs-seg__item', on && 'is-on'),
          onClick: function () { if (props.onChange) props.onChange(v); }
        }, l);
      })
    );
  }

  /* ---------- TextField ---------- */
  var fid = 0;
  function TextField(props) {
    var idRef = React.useRef(null);
    if (!idRef.current) idRef.current = props.id || 'abs-f' + (++fid);
    var id = idRef.current;
    var rest = omit(props, ['label', 'hint', 'error', 'mono', 'action', 'className', 'id']);
    var desc = props.error || props.hint;
    return h('div', { className: cx('abs-field', props.error && 'is-error', props.className) },
      props.label ? h('label', { className: 'body-strong abs-field__label', htmlFor: id }, props.label) : null,
      h('div', { className: 'abs-field__box' },
        h('input', Object.assign({ type: 'text' }, rest, {
          id: id, className: cx('abs-field__input', props.mono && 'is-mono'),
          'aria-invalid': props.error ? true : undefined,
          'aria-describedby': desc ? id + '-d' : undefined
        })),
        props.action || null
      ),
      desc ? h('div', { id: id + '-d', className: 'caption abs-field__desc' },
        props.error ? h(Icon, { name: 'alert', size: 16 }) : null, h('span', null, desc)) : null
    );
  }

  /* ---------- PlanCard ---------- */
  function PlanCard(props) {
    return h('button', {
      type: 'button', role: 'radio', 'aria-checked': !!props.selected,
      className: cx('abs-plan', props.selected && 'is-selected', props.className),
      onClick: props.onClick
    },
      h('span', { className: 'abs-plan__radio', 'aria-hidden': true }),
      h('span', { className: 'abs-plan__text' },
        h('span', { className: 'abs-plan__top' },
          h('span', { className: 'headline' }, props.title),
          props.badge ? h(Badge, { tone: props.selected ? 'inverse' : 'outline' }, props.badge) : null
        ),
        props.note ? h('span', { className: 'caption abs-plan__note' }, props.note) : null
      ),
      h('span', { className: 'abs-plan__price' },
        h('span', { className: 'title-2' }, props.price),
        props.period ? h('span', { className: 'caption abs-plan__period' }, props.period) : null
      )
    );
  }

  /* ---------- Badge ---------- */
  function Badge(props) {
    var tone = props.tone || 'neutral';
    return h('span', { className: cx('label', 'abs-badge', 'abs-badge--' + tone, props.className) },
      props.icon ? h(Icon, { name: props.icon, size: 12, strokeWidth: 2.25 }) : null, props.children);
  }

  /* ---------- Notice ---------- */
  function Notice(props) {
    var tone = props.tone || 'neutral';
    return h('div', { className: cx('abs-notice', 'abs-notice--' + tone, props.className), role: tone === 'danger' ? 'alert' : 'status' },
      h('span', { className: 'abs-notice__icon' }, h(Icon, { name: props.icon || (tone === 'danger' ? 'alert' : 'info'), size: 22 })),
      h('div', { className: 'abs-notice__text' },
        props.title ? h('div', { className: 'headline abs-notice__title' }, props.title) : null,
        props.children ? h('div', { className: 'body abs-notice__body' }, props.children) : null
      ),
      props.action || null
    );
  }

  var ABS = {
    Button: Button, ConnectButton: ConnectButton, ConnectionStatus: ConnectionStatus,
    ListGroup: ListGroup, ServerRow: ServerRow, SettingRow: SettingRow, Switch: Switch,
    Segmented: Segmented, TextField: TextField, PlanCard: PlanCard, Badge: Badge,
    Notice: Notice, Icon: Icon
  };
  window.ABS = Object.assign(window.ABS || {}, ABS);
})();
