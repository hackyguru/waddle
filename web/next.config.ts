import type { NextConfig } from "next";

// served at hackyguru.com/waddle (the main site forwards that path here)
const config: NextConfig = {
  basePath: "/waddle",
  turbopack: { root: __dirname },
  redirects: async () => [{ source: "/", destination: "/waddle", basePath: false, permanent: false }],
};

export default config;
