import { defineTrustedPlugin } from "../../apps/plugin-host/src/plugins/trusted";
import { appReleaseOptionsFromEnv, registerAppReleaseRoutes } from "./app-releases";
import { bugReportOptionsFromEnv } from "./bug-report";
import { registerBugReportRoutes } from "./bug-report-routes";
import { github } from "./forge";
import { githubIntegrationDriver, resolveGithubCredential } from "./github";
import { githubRepositoryCatalog } from "./repository-catalog";
import { REPOSITORY_PM_INSTRUCTIONS, repositorySearchTool } from "./repository-tool";
import { registerGithubRoutes } from "./routes";

export default defineTrustedPlugin({
  setup(host) {
    const { db } = host.core;
    // Pushes, pull requests and mirror clones use the GitHub connection made
    // in the app when the environment has no GITHUB_TOKEN; it is refreshed
    // before use.
    github.useAccountCredential(async () => {
      const config = await resolveGithubCredential(db, null, (input, init) => fetch(input, init), { env: {} });
      return config.token || null;
    });
    const catalog = githubRepositoryCatalog(db);
    github.repositories = catalog;
    host.tools.register(repositorySearchTool(() => catalog));
    host.agents?.extend(REPOSITORY_PM_INSTRUCTIONS);
    host.trackers.register(githubIntegrationDriver);
    host.forges.register(github);
  },
  routes(app, { db, store }) {
    registerGithubRoutes(app, db, store);
    registerBugReportRoutes(app, {
      ...bugReportOptionsFromEnv(),
      fetch: (input, init) => fetch(input, init),
      resolveToken: () => github.token(),
    });
    registerAppReleaseRoutes(app, {
      ...appReleaseOptionsFromEnv(),
      fetch: (input, init) => fetch(input, init),
      download: (url, init) => fetch(url, init),
      resolveToken: () => github.token(),
    });
  },
});
