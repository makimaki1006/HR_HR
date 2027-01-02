import type { NavItem, NavResponse } from './types';

interface NavBarProps {
  nav: NavResponse;
  screen: string;
}

export const isActive = (item: NavItem, screen: string): boolean =>
  item.kind === 'app' && item.href === `/app/${screen}`;

function NavLink({ item, screen, top = false }: { item: NavItem; screen: string; top?: boolean }) {
  const described = !top && item.title !== null;
  return (
    <a
      href={item.href}
      title={top ? (item.title ?? undefined) : undefined}
      aria-label={item.label}
      aria-describedby={described ? `smd-${item.id}` : undefined}
      aria-current={isActive(item, screen) ? 'page' : undefined}
      data-nav-id={item.id}
      className={top ? 'sm-top' : 'sm-item'}
    >
      <span className="sm-label">{item.label}</span>
      {described ? (
        <span className="sm-desc" id={`smd-${item.id}`}>
          {item.title}
        </span>
      ) : null}
    </a>
  );
}

/**
 * 上のメニュー。Rust の render_menu (src/handlers/nav.rs) と同じ形の HTML を出す。見た目は
 * /static/css/site_menu.css、閉じる操作と矢印キーは /static/js/site_menu.js (どちらも画面の HTML が読む)。
 */
export function NavBar({ nav, screen }: NavBarProps) {
  const visible = nav.items.filter((i) => !i.hidden);
  const groupLabel = new Map(nav.groups.map((g) => [g.id, g.label]));
  return (
    <nav className="sm-nav" aria-label="メニュー">
      {visible.map((item, at) => {
        const group = item.group;
        if (group === null) return <NavLink key={item.id} item={item} screen={screen} top />;
        // まとまりは、最初の項目の位置に 1 つだけ出す
        if (visible.findIndex((i) => i.group === group) !== at) return null;
        const members = visible.filter((i) => i.group === group);
        const current = members.some((i) => isActive(i, screen));
        return (
          <details
            key={`group:${group}`}
            name="site-menu"
            data-group-id={group}
            className={`sm-group${current ? ' sm-current' : ''}`}
          >
            <summary className="sm-top">
              {groupLabel.get(group) ?? group}
              <span className="sm-caret" aria-hidden="true">
                ▾
              </span>
            </summary>
            <div className="sm-panel">
              {members.map((i) => (
                <NavLink key={i.id} item={i} screen={screen} />
              ))}
            </div>
          </details>
        );
      })}
    </nav>
  );
}
