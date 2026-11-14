namespace Shop.Core
{
    public interface IEntity { bool Validate(); }

    public class User : IEntity
    {
        public string Name { get; set; }
        public bool Validate() => Name != null;
        public bool Save() { return Validate(); }  // @link Shop.Core/User.cs#Shop.Core.User.Validate
        public static User Create(string n) => new User { Name = n };  // @link Shop.Core/User.cs#Shop.Core.User, Shop.Core/User.cs#Shop.Core.User.Name
    }
}
