using System;
using System.Collections.Generic;
using Json = System.Text.Json;

namespace Acme.Shop
{
    /// <summary>An order.</summary>
    public class Order : Entity, IComparable<Order>
    {
        private readonly List<Line> _lines = new();

        public decimal Total { get; private set; }

        public Order(string id)
        {
            Id = id;
        }

        /// <summary>Adds a line.</summary>
        public void Add(Line line)
        {
            var copy = line.Clone();
            _lines.Add(copy);
            Recalculate();
        }

        internal void Recalculate() { Total = 0; }

        public int CompareTo(Order other) => Total.CompareTo(other.Total);
    }

    public interface IRepository { Order Find(string id); }

    public enum Status { Open, Closed }

    public record Line(string Sku, int Qty);

    public struct Money { public decimal Amount; }
}
