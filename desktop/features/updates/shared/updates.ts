import type {UpdateProduct} from './api';

export function updateCount(products: readonly UpdateProduct[]): number {
  return products.filter(product => product.current !== null && (product.offered !== null || product.held !== null)).length;
}
