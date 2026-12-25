// Adapted from https://github.com/busy-app/weather-app, MIT License, Copyright (c) 2026 Flipper FZCO.
/** Set at build time with `busy-cli build --addr`; `localhost` by default, the device the app runs on. */
declare const __BUSY_ADDR__: string


/** `dispatcher` is not in lib.dom. `useDeviceKey` authorizes the request with the device key. */
interface BusyRequestInit extends RequestInit {
  dispatcher?: {
    connect?: {
      useDeviceKey?: boolean
    }
  }
}

declare function fetch(
  input: RequestInfo | URL,
  init?: BusyRequestInit,
): Promise<Response>

/** A .anim file is a binary device asset; Vite returns its URL. */
declare module '*.anim' {
  const src: string
  export default src
}

type BusyInputEvent =
  | {
      readonly key: 'encoder'
      readonly action: 'clockwise' | 'counterclockwise'
      readonly delta: 1 | -1
    }
  | {
      readonly key: 'ok' | 'start' | 'back'
      readonly action: 'press' | 'release' | 'short' | 'long' | 'repeat'
    }

/** The runtime may stop the app once nothing else keeps it alive. */
type BusyUnbind = () => void

/** Throws a TypeError on an unknown type, or when a handler is already attached. */
declare function listen(
  type: 'input',
  handler: (event: BusyInputEvent) => void,
): BusyUnbind
