import '@testing-library/jest-dom/vitest';

// jsdom has no layout: give elements a size so virtualized lists render rows,
// and stub the scroll APIs it lacks.
Object.defineProperties(HTMLElement.prototype, {
  offsetHeight: { configurable: true, get: () => 640 },
  offsetWidth: { configurable: true, get: () => 1024 },
  clientWidth: { configurable: true, get: () => 1024 },
  clientHeight: { configurable: true, get: () => 640 },
});
Element.prototype.scrollTo = () => undefined;
Element.prototype.scrollIntoView = () => undefined;
