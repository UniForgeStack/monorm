import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { PanelLeftClose, PanelLeftOpen, Search } from "lucide-react";
import { DetailPage } from "./Detail";
import { FormPage } from "./Form";
import { Home } from "./Home";
import { ListPage } from "./List";
import { Password } from "./Password";
import { Sidebar } from "./Sidebar";
import { CommandSearch, EnvChip, ServiceSwitcher } from "./ShellParts";
import { UserFooter } from "./UserMenu";
import * as api from "./api";
import { Toaster } from "./components/ui/toast";
import { getZone, setZone, type Zone } from "./format";
import { applyBrand } from "./lib/theme";
import { BASE, LOGIN_URL, Link, withIdentity, type Route } from "./router";
import { Alert, Button, message } from "./ui";

const SIDEBAR = "monorm-admin-sidebar";
const wide = () => window.matchMedia("(min-width: 768px)").matches;
const savedOpen = () => {
  try {
    const v = window.localStorage.getItem(SIDEBAR);
    return v === null ? wide() : v === "open";
  } catch {
    return wide();
  }
};

export function Shell({ user, route: page }: { user: api.User | null; route: Route }) {
  const client = useQueryClient();
  const [zone, setZoneState] = useState<Zone>(getZone());
  const [open, setOpen] = useState(savedOpen);
  const [searching, setSearching] = useState(false);
  const site = useQuery({ queryKey: ["site"], queryFn: api.site, staleTime: Infinity });
  const brand = site.data?.brand;
  // A refused list goes back to pending while a page asks for it again, so the gate latches.
  const [settled, setSettled] = useState(false);
  if (!settled && !site.isPending) setSettled(true);
  const route = withIdentity(page, site.data?.resources.map((r) => r.name) ?? []);

  useEffect(() => {
    if (!brand) return;
    const serviceHasColor = !!brand.switcher?.services.some((svc) => svc.key === brand.switcher?.current && svc.color);
    applyBrand(brand.colors, serviceHasColor);
  }, [brand]);

  const toggle = () => {
    setOpen((o) => {
      try {
        window.localStorage.setItem(SIDEBAR, o ? "closed" : "open");
      } catch {
        // The choice then holds for this page only.
      }
      return !o;
    });
  };
  const signOut = async () => {
    await api.logout().catch(() => undefined);
    client.clear();
    window.location.assign(LOGIN_URL);
  };
  const current = "resource" in route ? route.resource : null;
  const footer = <UserFooter user={user} zone={zone} onZone={(z) => { setZone(z); setZoneState(z); }} onSignOut={signOut} />;

  const title = pageTitle(route, site.data);
  // The tab, the history and a screen reader name the page; a route change then changes the name.
  useEffect(() => {
    document.title = brand ? `${title} – ${brand.name}` : title;
  }, [title, brand?.name]);

  return (
    <div className="flex min-h-screen">
      {site.isError && (
        // The site list is refused (no permission): the account menu stays reachable.
        <aside id="sidebar" hidden={!open} className="flex w-64 shrink-0 flex-col justify-between border-r border-border bg-card p-2">
          <Link href={BASE} className="rounded-md p-2 text-sm font-semibold text-foreground no-underline hover:bg-accent">Admin</Link>
          {footer}
        </aside>
      )}
      {site.data && brand && (
        <Sidebar
          site={site.data}
          open={open}
          current={current}
          home={route.page === "home"}
          onNavigate={() => { if (!wide()) toggle(); }}
          header={<ServiceSwitcher brand={brand} />}
          footer={footer}
        />
      )}
      <div className="flex min-w-0 flex-1 flex-col">
        <header className="sticky top-0 z-30 flex h-14 items-center gap-3 border-b border-border bg-card px-3">
          <Button variant="ghost" size="icon" onClick={toggle} aria-label={open ? "Hide the sidebar" : "Show the sidebar"} aria-expanded={open} aria-controls="sidebar">
            {open ? <PanelLeftClose /> : <PanelLeftOpen />}
          </Button>
          <h1 id="page-title" className="m-0 truncate text-lg font-semibold text-foreground" data-testid="page-title">{title}</h1>
          {brand && <EnvChip brand={brand} />}
          <nav className="ml-4 hidden items-center gap-4 text-sm sm:flex" aria-label="Links">
            {brand?.links.map((l) => (
              <a key={l.url} href={l.url} className="text-muted-foreground hover:text-foreground">{l.label}</a>
            ))}
          </nav>
          {site.data && (
            <Button variant="plain" size="sm" className="ml-auto text-muted-foreground" onClick={() => setSearching(true)} aria-label="Search the resources (Ctrl+K)">
              <Search aria-hidden />
              <span className="hidden sm:inline">Search</span>
            </Button>
          )}
        </header>
        <main className="min-w-0 flex-1 p-4 md:p-6" aria-labelledby="page-title">
          {site.isError && <Alert>{message(site.error)}</Alert>}
          {/* A page names its resource by page path until the site list resolves the identity, so a resource page waits until the list loads or is refused. */}
          {route.page === "password" && <Password />}
          {route.page === "home" && <Home site={site.data} zone={zone} />}
          {settled && route.page === "list" && <ListPage resource={route.resource} zone={zone} site={site.data} />}
          {settled && route.page === "new" && <FormPage resource={route.resource} zone={zone} site={site.data} />}
          {settled && route.page === "edit" && <FormPage resource={route.resource} id={route.key} zone={zone} site={site.data} />}
          {settled && route.page === "detail" && <DetailPage resource={route.resource} id={route.key} zone={zone} site={site.data} />}
        </main>
      </div>
      {site.data && <CommandSearch site={site.data} open={searching} onOpenChange={setSearching} />}
      <Toaster />
    </div>
  );
}

/** The title of the top bar: the page of the route. */
function pageTitle(route: Route, site: api.Site | undefined): string {
  if (route.page === "home") return "Home";
  if (route.page === "password") return "Change password";
  if (route.page === "login") return "Sign in";
  const title = site?.resources.find((r) => r.name === route.resource)?.title ?? route.resource;
  if (route.page === "new") return `Add ${title}`;
  if (route.page === "list") return title;
  const key = decodeURIComponent(route.key);
  return route.page === "edit" ? `Change ${title} ${key}` : `${title} ${key}`;
}
