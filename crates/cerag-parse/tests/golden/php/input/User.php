<?php
namespace App\Models;

use Illuminate\Database\Eloquent\Model;
use App\Support\Str as S;

/**
 * A user.
 */
class User extends Model implements Authenticatable
{
    const ROLE = 'user';
    protected $fillable = ['name'];

    public function __construct(array $attrs = [])
    {
        parent::__construct($attrs);
    }

    public function displayName(): string
    {
        return S::title($this->name);
    }
}

function helper($x) { return strtoupper($x); }
