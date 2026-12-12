import { render, screen } from '@testing-library/react';
import { PlaceholderPage } from '@shared/PlaceholderPage';

describe('admin entry', () => {
  it('renders the placeholder page', () => {
    render(<PlaceholderPage title="admin" healthUrl="/healthz" />);
    expect(screen.getByRole('heading', { name: /AlchemyDrop · admin/ })).toBeInTheDocument();
  });
});
