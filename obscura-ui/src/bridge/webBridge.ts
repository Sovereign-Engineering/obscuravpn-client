// The web bridge emulates the native command bridge for `pnpm start:web`, keeps all state in memory

import { AccountId, generateAccountNumber } from '../common/accountUtils';
import { AccountInfo, ApiTimestamp, Exit, FundingMethod } from '../common/api';
import { AccountStatus, AppStatus, KnownFeatureFlagKey, NavigationView, OsStatusWVpnStatus, TransportKind, UpdaterStatusType, vpnStatusToNEVPNStatus } from '../common/appContext';
import { CachedValue, ExitList, ExitSelector, TunnelArgs } from './commands';

function makeExit(country_code: string, city_code: string, city_name: string): Exit {
  return {
    id: `${country_code}-${city_code}-01`,
    country_code,
    city_code,
    city_name,
    provider_id: `${country_code}-${city_code}-wg-001`,
    provider_url: 'https://servers.example',
    provider_name: 'Example Provider',
    provider_homepage_url: 'https://example.com',
  };
}

function makeFundedAccount(id: AccountId): AccountStatus {
  const now = Math.floor(Date.now() / 1000);
  const expiry = (now + 30 * 24 * 3600) as any as ApiTimestamp;
  return {
    account_info: {
      id,
      active: true,
      top_up: { active: true, credit_expires_at: expiry },
      apple_subscription: null,
      google_subscription: null,
      stripe_subscription: null,
      auto_renews: null,
      current_expiry: expiry,
      free_month_on_next_payment: false,
      free_trial: null,
      has_paid: true,
      nnn: null,
      primary_funding: FundingMethod.TOP_UP,
    },
    last_updated_sec: now,
  };
}

function matchesSelector(exit: Exit, selector: ExitSelector) {
  if ('exit' in selector) return exit.id === selector.exit.id;
  if ('city' in selector) return exit.country_code === selector.city.country_code && exit.city_code === selector.city.city_code;
  if ('country' in selector) return exit.country_code === selector.country.country_code;
  return true;
}

const EXIT_LIST: CachedValue<ExitList> = {
  version: '1',
  last_updated: 0,
  value: {
    exits: [
      makeExit('us', 'nyc', 'New York'),
      makeExit('us', 'lax', 'Los Angeles'),
      makeExit('ca', 'yyz', 'Toronto'),
      makeExit('gb', 'lon', 'London'),
      makeExit('de', 'fra', 'Frankfurt'),
      makeExit('nl', 'ams', 'Amsterdam'),
      makeExit('jp', 'tyo', 'Tokyo'),
      makeExit('sg', 'sin', 'Singapore'),
      makeExit('au', 'syd', 'Sydney'),
    ],
  },
};

let account: AccountStatus | null = makeFundedAccount(generateAccountNumber());
let connectedAtMs = 0;
let connectTimer: ReturnType<typeof setTimeout> | undefined;

const appStatus: Omit<AppStatus, 'version' | 'accountId' | 'account'> = {
  dnsContentBlock: { ad: true, tracker: true, malware: true, adult: false, gambling: false, socialMedia: false },
  vpnStatus: { disconnected: {} },
  pinnedLocations: [],
  lastChosenExit: { any: {} },
  inNewAccountFlow: false,
  apiUrl: 'https://v1.api.prod.obscura.net/api',
  autoConnect: false,
  featureFlags: {},
  featureFlagKeys: Object.values(KnownFeatureFlagKey),
  useSystemDns: false,
  localNetworkAccess: false,
  tailscaleBypass: false,
  wireguardBypass: false,
};

const osStatus: Omit<OsStatusWVpnStatus, 'version' | 'internetAvailable' | 'osVpnStatus'> = {
  srcVersion: 'web',
  strictLeakPrevention: false,
  debugBundleStatus: { inProgress: false, latestPath: null, inProgressCounter: 0 },
  canSendMail: false,
  navigationView: NavigationView.Connection,
  colorScheme: 'auto',
  updaterStatus: { type: UpdaterStatusType.Uninitiated },
};

// The native app supplies the navigation. The web bridge adds a bar of buttons as a replacement.
const navigationBar = document.createElement('nav');
navigationBar.style.cssText = 'position: fixed; bottom: 8px; left: 50%; translate: -50%; z-index: 100; gap: 4px;';
for (const view of Object.values(NavigationView)) {
  const button = document.createElement('button');
  button.textContent = view;
  button.onclick = () => update(osStatus, { navigationView: view });
  navigationBar.append(button);
}
document.body.append(navigationBar);

function syncNavigationBar() {
  navigationBar.style.display = account && !appStatus.inNewAccountFlow ? 'flex' : 'none';
  navigationBar.querySelectorAll('button').forEach(button => {
    button.disabled = button.textContent === osStatus.navigationView;
  });
}
syncNavigationBar();

let version = 0;
const changeWaiters: (() => void)[] = [];

function notifyChange() {
  version += 1;
  for (const resolve of changeWaiters.splice(0)) resolve();
  syncNavigationBar();
}

function update<T extends object>(target: T, changes: Partial<T>) {
  Object.assign(target, changes);
  notifyChange();
}

// A status command does not return until the version is different from `knownVersion`.
async function waitForChange(knownVersion: string | null) {
  if (knownVersion === String(version)) {
    await new Promise<void>(resolve => changeWaiters.push(resolve));
  }
}

const COMMANDS: Record<string, (args: any) => unknown> = {
  getStatus: async ({ knownVersion }) => {
    await waitForChange(knownVersion);
    return { ...appStatus, version: String(version), accountId: account?.account_info.id, account };
  },
  getOsStatus: async ({ knownVersion }) => {
    await waitForChange(knownVersion);
    return {
      ...osStatus,
      version: String(version),
      internetAvailable: navigator.onLine,
      osVpnStatus: vpnStatusToNEVPNStatus(appStatus.vpnStatus),
    };
  },
  // The exit list does not change. A caller that has the list waits forever.
  getExitList: ({ knownVersion }) => knownVersion === EXIT_LIST.version ? new Promise(() => {}) : EXIT_LIST,
  getTrafficStats: () => ({
    connectedMs: appStatus.vpnStatus.connected ? Date.now() - connectedAtMs : 0,
    connId: 'web',
    txBytes: 0,
    rxBytes: 0,
    latestLatencyMs: 0,
  }),
  apiGetAccountInfo: () => account?.account_info,
  apiServiceStatus: () => ({
    free_trial: { available: false },
    nnn: { claimed_months_target: 0, claimed_months_total: 0, submissions_open: false },
  }),
  login: ({ accountId }) => {
    account = makeFundedAccount(accountId);
    notifyChange();
  },
  logout: () => {
    account = null;
    notifyChange();
  },
  startTunnel: args => {
    const tunnelArgs: TunnelArgs = JSON.parse(args.tunnelArgs);
    clearTimeout(connectTimer);
    update(appStatus, {
      lastChosenExit: tunnelArgs.exit,
      vpnStatus: { connecting: { connectError: null, reconnecting: false, tunnelArgs } },
    });
    connectTimer = setTimeout(() => {
      connectedAtMs = Date.now();
      update(appStatus, {
        vpnStatus: {
          connected: {
            exit: EXIT_LIST.value.exits.find(exit => matchesSelector(exit, tunnelArgs.exit))!,
            clientPublicKey: 'example-client-public-key',
            exitPublicKey: 'example-exit-public-key',
            transport: TransportKind.Quic,
            tunnelArgs,
          },
        },
      });
    }, 1200);
  },
  stopTunnel: () => {
    clearTimeout(connectTimer);
    update(appStatus, { vpnStatus: { disconnected: {} } });
  },
  debugBundle: () => {
    const latestPath = '/tmp/obscura-debug-bundle.zip';
    update(osStatus, { debugBundleStatus: { inProgress: false, latestPath, inProgressCounter: 0 } });
    return latestPath;
  },
  setInNewAccountFlow: ({ value }) => update(appStatus, { inNewAccountFlow: value }),
  setPinnedExits: ({ exits }) => update(appStatus, { pinnedLocations: exits }),
  setFeatureFlag: ({ flag, active }) => update(appStatus, { featureFlags: { ...appStatus.featureFlags, [flag]: active } }),
  setDnsContentBlock: ({ value }) => update(appStatus, { dnsContentBlock: value }),
  setAutoConnect: ({ enable }) => update(appStatus, { autoConnect: enable }),
  setUseSystemDns: ({ enable }) => update(appStatus, { useSystemDns: enable }),
  setNavigationView: ({ view }) => update(osStatus, { navigationView: view }),
  setColorScheme: ({ value }) => update(osStatus, { colorScheme: value }),
};

export async function runCommand(commandJson: string): Promise<string> {
  const command: Record<string, any> = JSON.parse(commandJson);
  const [name, args] = Object.entries(command)[0]!;
  // The UI puts a command for the Rust library in a `jsonFfiCmd` command.
  if (name === 'jsonFfiCmd') return runCommand(args.cmd);
  // A command that the web bridge does not know returns null.
  return JSON.stringify(await COMMANDS[name]?.(args) ?? null);
}

window.addEventListener('online', notifyChange);
window.addEventListener('offline', notifyChange);

// Use the browser console to change the account. Example: `webBridgeSetAccountInfo({ active: false })`.
Object.assign(window, {
  webBridgeSetAccountInfo: (changes: Partial<AccountInfo>) => account && update(account.account_info, changes),
});
