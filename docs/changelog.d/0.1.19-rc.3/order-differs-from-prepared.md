### Perps and stop-loss

- An order whose price or size differs from the one prepared with a stop-loss is now refused before it is sent (`order_differs_from_prepared`, `sent: false`). Before, it was sent without the stop-loss. Prepare it again with the price and size you want, then send exactly what that answer gives.
- Writing the same number another way (`1.0` or `1`) still counts as the same order.
